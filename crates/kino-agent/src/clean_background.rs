//! A shot without its figure (`cut_out {output:"background"}`): each frame's hole is filled with
//! what the other frames of the same shot show there. How the background moved from frame to frame
//! is measured here on the pixels outside the figure; what no frame shows is painted once by a
//! local model (`Painter`) in one frame and carried to the others, so it stays put.
//!
//! Frames are RGBA here, and their alpha marks the hole (`HOLE`), the picture (`OPEN`) or someone
//! else in it (`STAYS`): they are neither taken out nor shown in the hole.

use std::io::{BufWriter, Write};
use std::path::PathBuf;

use kino_ml::inpaint::Inpainter;
use kino_ml::onnx::OnnxRuntimeManager;
use kino_ml::transcribe::WhisperModelSpec;
use rayon::prelude::*;
use serde_json::{Value, json};

use crate::local_models::LocalModel;

/// The long side of the picture the motion is measured on, in pixels.
const MEASURE_SIDE: usize = 480;
/// Motion is measured from a picture this wide up to the full measuring size.
const COARSE_SIDE: usize = 40;
/// Pixels around a hole whose real color the fill is matched to.
const RING: usize = 6;
/// The most frames of one shot the model paints in.
const MAX_PAINTED: usize = 8;
/// A shot is painted until no frame misses more than this share of its picture.
const MISSING: f64 = 0.0004;
/// The background's motion is lost where less than this share of its pixels fits it.
const FITS: f64 = 0.35;
/// The long side of the picture that light and mismatch are compared on.
const LIGHT_SIDE: usize = 160;
/// A frame whose picture beside the hole differs by more than this (of 255, its light taken out)
/// shows something else there (a door that has fallen since): another one or the model fills it.
const UNLIKE: f32 = 26.0;
/// A frame whose fill differs from the picture beside it by more than this (of 255) may show.
const SEAM: f32 = 14.0;

/// The most frames filled together (they wait in a file of 4 bytes a pixel): 16 s at 30 a second.
const TOGETHER: usize = 480;

const HOLE: u8 = 255;
const OPEN: u8 = 0;
const STAYS: u8 = 1;

pub(crate) type Homography = [f64; 9];
pub(crate) const STILL: Homography = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];

/// Paints the marked pixels of an RGB picture (width, height, rgb, mask) from what is around them.
pub(crate) type Painter<'a> =
    dyn FnMut(usize, usize, &[u8], &[bool]) -> Result<Vec<u8>, String> + 'a;

pub(crate) fn times(a: &Homography, b: &Homography) -> Homography {
    let mut out = [0.0; 9];
    for (i, cell) in out.iter_mut().enumerate() {
        *cell = (0..3).map(|k| a[i / 3 * 3 + k] * b[k * 3 + i % 3]).sum();
    }
    out.map(|v| v / out[8])
}

pub(crate) fn inverse(m: &Homography) -> Homography {
    let [a, b, c, d, e, f, g, h, i] = *m;
    let out = [
        e * i - f * h,
        c * h - b * i,
        b * f - c * e,
        f * g - d * i,
        a * i - c * g,
        c * d - a * f,
        d * h - e * g,
        b * g - a * h,
        a * e - b * d,
    ];
    out.map(|v| v / out[8])
}

pub(crate) fn moved(m: &Homography, x: f64, y: f64) -> (f64, f64) {
    let w = m[6] * x + m[7] * y + m[8];
    (
        (m[0] * x + m[1] * y + m[2]) / w,
        (m[3] * x + m[4] * y + m[5]) / w,
    )
}

/// One size of a frame to measure on: its brightness and where the background shows.
pub(crate) struct Level {
    pub(crate) w: usize,
    pub(crate) h: usize,
    pub(crate) luma: Vec<f32>,
    pub(crate) open: Vec<bool>,
    /// A motion is only believed when this many pixels take part.
    pub(crate) least: usize,
    /// How much detail, in brightness a pixel, a direction must have to be measured freely: with
    /// less, that part of the motion stays near its start. 0 for a whole picture.
    pub(crate) firm: f64,
}

/// A frame at each measuring size, the smallest first.
pub(crate) struct Measured(pub(crate) Vec<Level>);

impl Measured {
    fn new(frame: &[u8], w: usize, h: usize) -> Self {
        let step = (w.max(h).div_ceil(MEASURE_SIDE)).max(1);
        let (sw, sh) = (w / step, h / step);
        let mut first = Level {
            w: sw,
            h: sh,
            luma: vec![0.0; sw * sh],
            open: vec![true; sw * sh],
            least: sw * sh / 5,
            firm: 0.0,
        };
        for y in 0..sh {
            for x in 0..sw {
                let (mut sum, mut open) = (0u32, true);
                for yy in y * step..(y + 1) * step {
                    for xx in x * step..(x + 1) * step {
                        let p = &frame[(yy * w + xx) * 4..][..4];
                        sum += u32::from(p[0]) * 2 + u32::from(p[1]) * 5 + u32::from(p[2]);
                        open &= p[3] == OPEN;
                    }
                }
                first.luma[y * sw + x] = sum as f32 / (8 * step * step) as f32;
                first.open[y * sw + x] = open;
            }
        }
        let mut levels = vec![first];
        while levels
            .last()
            .is_some_and(|l| l.w.max(l.h) / 2 >= COARSE_SIDE && l.w.min(l.h) > 16)
        {
            let half = levels.last().expect("a level").half();
            levels.push(half);
        }
        levels.reverse();
        Self(levels)
    }
}

impl Level {
    /// The same picture at half the size.
    pub(crate) fn half(&self) -> Self {
        let (nw, nh) = (self.w / 2, self.h / 2);
        let mut half = Self {
            w: nw,
            h: nh,
            luma: vec![0.0; nw * nh],
            open: vec![true; nw * nh],
            least: self.least / 4,
            firm: self.firm,
        };
        for y in 0..nh {
            for x in 0..nw {
                let at = [0, 1, self.w, self.w + 1].map(|d| y * 2 * self.w + x * 2 + d);
                half.luma[y * nw + x] = at.iter().map(|i| self.luma[*i]).sum::<f32>() / 4.0;
                half.open[y * nw + x] = at.iter().all(|i| self.open[*i]);
            }
        }
        half
    }

    /// Pixels to the shared measure: the picture's center is 0, half its width 1.
    pub(crate) fn place(&self, x: f64, y: f64) -> (f64, f64) {
        let s = self.w as f64 / 2.0;
        ((x + 0.5) / s - 1.0, (y + 0.5 - self.h as f64 / 2.0) / s)
    }

    pub(crate) fn pixel(&self, x: f64, y: f64) -> (f64, f64) {
        let s = self.w as f64 / 2.0;
        ((x + 1.0) * s - 0.5, y * s + self.h as f64 / 2.0 - 0.5)
    }

    /// The brightness at a spot, or None outside the picture and in the hole.
    pub(crate) fn at(&self, x: f64, y: f64) -> Option<f32> {
        let (x0, y0) = (x.floor(), y.floor());
        if x0 < 0.0 || y0 < 0.0 || x0 + 1.0 >= self.w as f64 || y0 + 1.0 >= self.h as f64 {
            return None;
        }
        let (fx, fy) = ((x - x0) as f32, (y - y0) as f32);
        let i = y0 as usize * self.w + x0 as usize;
        if !(self.open[i] && self.open[i + 1] && self.open[i + self.w] && self.open[i + self.w + 1])
        {
            return None;
        }
        let top = self.luma[i] * (1.0 - fx) + self.luma[i + 1] * fx;
        let low = self.luma[i + self.w] * (1.0 - fx) + self.luma[i + self.w + 1] * fx;
        Some(top * (1.0 - fy) + low * fy)
    }
}

/// Solves a symmetric system by elimination; None when it has no single answer.
#[allow(clippy::needless_range_loop)]
pub(crate) fn solve<const N: usize>(
    mut a: [[f64; N]; N],
    mut b: [f64; N],
    used: usize,
) -> Option<[f64; N]> {
    for c in 0..used {
        let p = (c..used).max_by(|i, j| a[*i][c].abs().total_cmp(&a[*j][c].abs()))?;
        if a[p][c].abs() < 1e-9 {
            return None;
        }
        a.swap(c, p);
        b.swap(c, p);
        for r in c + 1..used {
            let k = a[r][c] / a[c][c];
            for j in c..used {
                a[r][j] -= k * a[c][j];
            }
            b[r] -= k * b[c];
        }
    }
    let mut out = [0.0; N];
    for c in (0..used).rev() {
        let sum: f64 = (c + 1..used).map(|j| a[c][j] * out[j]).sum();
        out[c] = (b[c] - sum) / a[c][c];
    }
    Some(out)
}

/// How far a guess is off at one size: the middle difference of brightness (gain and offset
/// taken out by the means), or infinity when too little of the background is in both.
fn off_by(a: &Level, b: &Level, to: &Homography) -> f32 {
    let mut pairs = Vec::with_capacity(a.w * a.h);
    for y in 0..a.h {
        for x in 0..a.w {
            if !a.open[y * a.w + x] {
                continue;
            }
            let (px, py) = a.place(x as f64, y as f64);
            let (qx, qy) = moved(to, px, py);
            let (qx, qy) = b.pixel(qx, qy);
            if let Some(v) = b.at(qx, qy) {
                pairs.push((a.luma[y * a.w + x], v));
            }
        }
    }
    if pairs.len() < a.least.max(1) {
        return f32::INFINITY;
    }
    let n = pairs.len() as f32;
    let (ma, mb) = (pairs.iter()).fold((0.0, 0.0), |s, p| (s.0 + p.0 / n, s.1 + p.1 / n));
    let mut off: Vec<f32> = pairs
        .iter()
        .map(|p| ((p.0 - ma) - (p.1 - mb)).abs())
        .collect();
    if a.firm > 0.0 {
        // Most of a road or a wall is plain: its few marks have to count.
        return off.iter().map(|v| v.min(40.0)).sum::<f32>() / n;
    }
    let mid = off.len() / 2;
    *off.select_nth_unstable_by(mid, f32::total_cmp).1
}

/// Measures how the background moved from frame `a` to frame `b` (the pixels outside both holes),
/// from the smallest size up; what moves another way (a second figure, a flag) counts less and
/// less. None when most of the picture does not follow one motion.
pub(crate) fn motion(a: &Measured, b: &Measured, guess: &Homography) -> Option<Homography> {
    // The start: the motion before this one, none, or the best shift at the smallest size.
    motion_from(a, b, &[*guess, STILL], (&STILL, a.0[0].w / 5))
}

/// The same from given starts, and from `around` shifted by up to `reach` pixels of the smallest
/// size.
pub(crate) fn motion_from(
    a: &Measured,
    b: &Measured,
    starts: &[Homography],
    (around, reach): (&Homography, usize),
) -> Option<Homography> {
    let (small_a, small_b) = (&a.0[0], &b.0[0]);
    let shift = |dx: i32, dy: i32| {
        let s = small_a.w as f64 / 2.0;
        let mut to = STILL;
        (to[2], to[5]) = (f64::from(dx) / s, f64::from(dy) / s);
        times(&to, around)
    };
    let reach = reach as i32;
    let shifts = (-reach..=reach).flat_map(|dy| (-reach..=reach).map(move |dx| (dx, dy)));
    let starts: Vec<Homography> = (starts.iter().copied())
        .chain(shifts.map(|(dx, dy)| shift(dx, dy)))
        .collect();
    let offs: Vec<f32> = (starts.par_iter())
        .map(|to| off_by(small_a, small_b, to))
        .collect();
    let mut to = (offs.into_iter().zip(starts))
        .min_by(|x, y| x.0.total_cmp(&y.0))
        .filter(|(off, _)| off.is_finite())?
        .1;
    let (mut gain, mut offset, mut share) = (1.0, 0.0, 0.0);
    // How far the shape has gone from the start.
    let mut gone = [0.0; 8];
    for (level, (a, b)) in a.0.iter().zip(&b.0).enumerate() {
        // A shift and a turn first, the whole perspective once the picture has detail.
        let few = a.open.iter().filter(|open| **open).count() < 600;
        let shape = if level == 0 || few { 6 } else { 8 };
        let used = shape + 2;
        for _ in 0..12 {
            let row_of = |y: usize| {
                let mut rows: Vec<([f64; 10], f64)> = Vec::with_capacity(a.w);
                for x in 1..a.w - 1 {
                    let i = y * a.w + x;
                    if ![i, i - 1, i + 1, i - a.w, i + a.w]
                        .iter()
                        .all(|k| a.open[*k])
                    {
                        continue;
                    }
                    let (px, py) = a.place(x as f64, y as f64);
                    let (qx, qy) = moved(&to, px, py);
                    let (qx, qy) = b.pixel(qx, qy);
                    let Some(v) = b.at(qx, qy) else {
                        continue;
                    };
                    let s = a.w as f64 / 2.0;
                    let gx = f64::from(a.luma[i + 1] - a.luma[i - 1]) / 2.0 * s;
                    let gy = f64::from(a.luma[i + a.w] - a.luma[i - a.w]) / 2.0 * s;
                    let t = f64::from(a.luma[i]);
                    let out = gx * px + gy * py;
                    let mut row = [
                        gx * px,
                        gx * py,
                        gx,
                        gy * px,
                        gy * py,
                        gy,
                        -out * px,
                        -out * py,
                        0.0,
                        0.0,
                    ];
                    (row[shape], row[shape + 1]) = (t / 255.0, 1.0);
                    rows.push((row, f64::from(v) - gain * t - offset));
                }
                rows
            };
            // In the order of the picture, so the answer is the same each time.
            let rows: Vec<Vec<_>> = (1..a.h - 1).into_par_iter().map(row_of).collect();
            let rows = rows.concat();
            if rows.len() < a.least {
                return None;
            }
            // On a plain road or wall only the marks tell how well it lines up.
            let detail = |r: &([f64; 10], f64)| r.0[2] * r.0[2] + r.0[5] * r.0[5];
            let marks = if a.firm > 0.0 {
                rows.iter().map(detail).sum::<f64>() / rows.len() as f64
            } else {
                0.0
            };
            let mut sizes: Vec<f64> = (rows.iter())
                .filter(|r| detail(r) >= marks)
                .map(|r| r.1.abs())
                .collect();
            let mid = sizes.len() / 2;
            let spread = (*sizes.select_nth_unstable_by(mid, f64::total_cmp).1 * 1.5).max(0.8);
            let limit = spread * 3.0;
            let (sums, mut right, fits) = rows
                .par_chunks(4096)
                .map(|rows| {
                    let (mut m, mut r, mut fits) = ([[0.0; 10]; 10], [0.0; 10], 0usize);
                    for (row, left) in rows {
                        let u = left / limit;
                        if u.abs() >= 1.0 {
                            continue;
                        }
                        fits += 1;
                        let weight = (1.0 - u * u) * (1.0 - u * u);
                        for i in 0..used {
                            let k = weight * row[i];
                            r[i] += k * left;
                            for j in 0..=i {
                                m[i][j] += k * row[j];
                            }
                        }
                    }
                    (m, r, fits)
                })
                .reduce(
                    || ([[0.0; 10]; 10], [0.0; 10], 0),
                    |mut a, b| {
                        for i in 0..10 {
                            a.1[i] += b.1[i];
                            for j in 0..10 {
                                a.0[i][j] += b.0[i][j];
                            }
                        }
                        (a.0, a.1, a.2 + b.2)
                    },
                );
            share = fits as f64 / rows.len() as f64;
            let firm = fits as f64 * (a.firm * a.w as f64 / 2.0).powi(2);
            let mut full = sums;
            for i in 0..used {
                for j in i + 1..used {
                    full[i][j] = sums[j][i];
                }
                full[i][i] += 1e-6 * full[i][i] + 1e-9;
                if i < shape {
                    full[i][i] += firm;
                    right[i] -= firm * gone[i];
                }
            }
            let found = solve(full, right, used)?;
            let mut by = [0.0; 8];
            by[..shape].copy_from_slice(&found[..shape]);
            gain += found[shape] / 255.0;
            offset += found[shape + 1];
            // The light's change is measured on the first picture, so the shape's part is too.
            let by = by.map(|v| v / gain.clamp(0.25, 4.0));
            for (gone, by) in gone.iter_mut().zip(by) {
                *gone += by;
            }
            let change = [
                1.0 + by[0],
                by[1],
                by[2],
                by[3],
                1.0 + by[4],
                by[5],
                by[6],
                by[7],
                1.0,
            ];
            to = times(&to, &inverse(&change));
            if !to.iter().all(|v| v.is_finite()) {
                return None;
            }
            if by.iter().all(|v| v.abs() * (a.w as f64) < 0.02) {
                break;
            }
        }
    }
    (share >= FITS && (0.25..4.0).contains(&gain)).then_some(to)
}

/// What filling a shot's holes did, for the receipt.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Filled {
    /// Hole pixels, and how many of them another frame showed.
    pub hole: u64,
    pub seen: u64,
    /// Frames the model painted in, and why it did not when it was needed.
    pub painted: usize,
    pub unpainted: Option<String>,
    /// Frames whose fill differs a lot from the picture around it (counted from the shot's start).
    pub rough: Vec<usize>,
}

/// A frame the model painted in, whole (RGBA, `HOLE` where nothing is known).
struct Patch {
    of: usize,
    rgba: Vec<u8>,
}

/// A frame made small, for its light.
struct Small {
    w: usize,
    h: usize,
    rgb: Vec<[f32; 3]>,
    open: Vec<bool>,
}

impl Small {
    fn new(frame: &[u8], w: usize, h: usize) -> Self {
        let step = w.max(h).div_ceil(LIGHT_SIDE);
        let (sw, sh) = ((w / step).max(1), (h / step).max(1));
        let (mut rgb, mut open) = (Vec::with_capacity(sw * sh), Vec::with_capacity(sw * sh));
        for y in 0..sh {
            for x in 0..sw {
                let (mut sum, mut all) = ([0u32; 3], true);
                for yy in y * h / sh..(y + 1) * h / sh {
                    for p in frame[(yy * w + x * w / sw) * 4..(yy * w + (x + 1) * w / sw) * 4]
                        .as_chunks::<4>()
                        .0
                    {
                        (0..3).for_each(|c| sum[c] += u32::from(p[c]));
                        all &= p[3] == OPEN;
                    }
                }
                let size = ((y + 1) * h / sh - y * h / sh) * ((x + 1) * w / sw - x * w / sw);
                rgb.push(sum.map(|v| v as f32 / size as f32));
                open.push(all);
            }
        }
        let (w, h) = (sw, sh);
        Self { w, h, rgb, open }
    }

    /// The mix of the four cells around a spot (0 to 1 across the picture), all of them open.
    fn at(&self, u: f64, v: f64) -> Option<[f32; 3]> {
        let (x, y) = (u * self.w as f64 - 0.5, v * self.h as f64 - 0.5);
        if !(x >= 0.0 && y >= 0.0 && x < self.w as f64 - 1.0 && y < self.h as f64 - 1.0) {
            return None;
        }
        let i = y as usize * self.w + x as usize;
        let four = [i, i + 1, i + self.w, i + self.w + 1];
        (four.iter().all(|k| self.open[*k])).then(|| {
            mix(
                four.map(|k| self.rgb[k]),
                x.fract() as f32,
                y.fract() as f32,
            )
        })
    }
}

/// The mix of a small picture's cells at a spot (0 to 1 across it).
fn read<const N: usize>(cells: &[[f32; N]], (w, h): (usize, usize), u: f32, v: f32) -> [f32; N] {
    let x = (u * w as f32 - 0.5).clamp(0.0, (w - 1) as f32);
    let y = (v * h as f32 - 0.5).clamp(0.0, (h - 1) as f32);
    let i = y as usize * w + x as usize;
    let right = usize::from(x as usize + 1 < w);
    let down = if y as usize + 1 < h { w } else { 0 };
    let four = [i, i + right, i + down, i + right + down].map(|k| cells[k]);
    mix(four, x.fract(), y.fract())
}

fn mix<const N: usize>([a, b, c, d]: [[f32; N]; 4], fx: f32, fy: f32) -> [f32; N] {
    std::array::from_fn(|i| {
        let (top, low) = (a[i] + (b[i] - a[i]) * fx, c[i] + (d[i] - c[i]) * fx);
        top + (low - top) * fy
    })
}

/// A shot: its frames one after another (RGBA, w x h).
pub(crate) struct Shot<'a> {
    pub w: usize,
    pub h: usize,
    pub frames: &'a [u8],
}

impl Shot<'_> {
    fn len(&self) -> usize {
        self.frames.len() / (self.w * self.h * 4)
    }

    fn frame(&self, i: usize) -> &[u8] {
        let size = self.w * self.h * 4;
        &self.frames[i * size..(i + 1) * size]
    }
}

/// How far past a matte its soft edge and the blur of its motion go, in pixels.
fn reach(w: usize, h: usize) -> f64 {
    (w.max(h) as f64 * 0.007).max(2.0)
}

/// The hole a matte leaves: every pixel the figure touches and a little around it (its soft edge
/// and the blur of its motion hold some of it), as `HOLE` and `OPEN`.
fn hole_of(matte: &[u8], w: usize, h: usize) -> Vec<u8> {
    let solid: Vec<u8> = matte.iter().map(|v| if *v > 8 { 255 } else { 0 }).collect();
    let grown = crate::cutout_matte::grow(&solid, w, h, reach(w, h));
    // What the figure closes in is the figure's too, as a gap in a matte would show it.
    let mut out = vec![HOLE; w * h];
    let edge = (0..w).flat_map(|x| [x, (h - 1) * w + x]);
    let mut open: Vec<usize> = edge
        .chain((0..h).flat_map(|y| [y * w, y * w + w - 1]))
        .collect();
    while let Some(k) = open.pop() {
        if grown[k] > 0 || out[k] == OPEN {
            continue;
        }
        out[k] = OPEN;
        let x = k % w;
        open.extend((x > 0).then(|| k - 1));
        open.extend((x + 1 < w).then_some(k + 1));
        open.extend(k.checked_sub(w));
        open.extend((k + w < w * h).then_some(k + w));
    }
    out
}

/// The box around the marked pixels, `more` pixels larger: x0, y0, x1, y1 (ends left out).
fn box_of(marks: &[u8], w: usize, h: usize, more: usize) -> Option<[usize; 4]> {
    let mut b = [w, h, 0, 0];
    for y in 0..h {
        let row = &marks[y * w..(y + 1) * w];
        if let Some(first) = row.iter().position(|m| *m > 0) {
            let last = row.iter().rposition(|m| *m > 0).unwrap_or(first);
            b = [b[0].min(first), b[1].min(y), b[2].max(last + 1), y + 1];
        }
    }
    (b[2] > 0).then(|| {
        [
            b[0].saturating_sub(more),
            b[1].saturating_sub(more),
            (b[2] + more).min(w),
            (b[3] + more).min(h),
        ]
    })
}

/// Spreads the known values (`weight` over 0) smoothly over the others, by halving the picture
/// until they meet and going back up.
fn spread<const N: usize>(
    value: Vec<[f32; N]>,
    weight: Vec<f32>,
    w: usize,
    h: usize,
) -> Vec<[f32; N]> {
    if w.max(h) <= 2 {
        let total: f32 = weight.iter().sum::<f32>().max(1e-6);
        let mean = |c| value.iter().map(|v| v[c]).sum::<f32>() / total;
        return vec![std::array::from_fn(mean); w * h];
    }
    let (nw, nh) = (w.div_ceil(2), h.div_ceil(2));
    let mut small = vec![[0f32; N]; nw * nh];
    let mut small_weight = vec![0f32; nw * nh];
    for y in 0..h {
        for x in 0..w {
            let (from, to) = (y * w + x, y / 2 * nw + x / 2);
            small_weight[to] += weight[from] / 4.0;
            for c in 0..N {
                small[to][c] += value[from][c] / 4.0;
            }
        }
    }
    let under = spread(small, small_weight, nw, nh);
    let mut out = value;
    let rows = out.par_chunks_mut(w).with_min_len(64);
    rows.enumerate().for_each(|(y, row)| {
        for (x, cell) in row.iter_mut().enumerate() {
            let own = weight[y * w + x].min(1.0);
            let (sx, sy) = ((x as f32 - 0.5) / 2.0, (y as f32 - 0.5) / 2.0);
            let (x0, y0) = (sx.max(0.0) as usize, sy.max(0.0) as usize);
            let (x1, y1) = ((x0 + 1).min(nw - 1), (y0 + 1).min(nh - 1));
            let (fx, fy) = ((sx - x0 as f32).max(0.0), (sy - y0 as f32).max(0.0));
            for c in 0..N {
                let top = under[y0 * nw + x0][c] * (1.0 - fx) + under[y0 * nw + x1][c] * fx;
                let low = under[y1 * nw + x0][c] * (1.0 - fx) + under[y1 * nw + x1][c] * fx;
                let below = top * (1.0 - fy) + low * fy;
                // `value` is already times its weight.
                cell[c] += (1.0 - own) * below;
            }
        }
    });
    out
}

/// The frames looked at for a hole of frame `at`, on one side of it: each of the nearest, then
/// fewer and fewer.
fn beside(at: usize, frames: usize, forward: bool) -> Vec<usize> {
    let (mut out, mut away) = (Vec::new(), 1usize);
    loop {
        let to = if forward {
            Some(at + away).filter(|i| *i < frames)
        } else {
            at.checked_sub(away)
        };
        let Some(to) = to else { break };
        out.push(to);
        away += 1 + away / 8;
    }
    let end = if forward { frames - 1 } else { 0 };
    if end != at && out.last() != Some(&end) {
        out.push(end);
    }
    out
}

/// A shot being filled: how its background moved, from frame 0 to each (None: another stretch
/// starts there, whose frames say nothing of the ones before).
struct Work<'a> {
    shot: &'a Shot<'a>,
    /// The stretch of a frame and its motion from the stretch's start.
    of: Vec<(usize, Homography)>,
    small: Vec<Small>,
    moving: Vec<Vec<[f32; 1]>>,
    patches: Vec<Patch>,
}

/// Frame `at`'s pixels to frame `to`'s, in pixels, with what its picture is off by.
struct Way<'a> {
    map: Homography,
    /// What to add to its color, and how unlike it is there (of 255), over the small picture.
    off: Vec<[f32; 4]>,
    small: (usize, usize),
    /// What moves on its own in that frame.
    moving: &'a [[f32; 1]],
    away: f32,
    rgba: &'a [u8],
    /// The frame as it came: what was its hole is background now, whatever moves around it.
    came: &'a [u8],
}

impl Way<'_> {
    fn look(&self, x: usize, y: usize, w: usize, h: usize) -> Option<[f32; 3]> {
        let (sx, sy) = moved(&self.map, x as f64, y as f64);
        if !(sx >= 1.0 && sy >= 1.0 && sx < w as f64 - 2.0 && sy < h as f64 - 2.0) {
            return None;
        }
        let (x0, y0) = (sx as usize, sy as usize);
        let i = (y0 * w + x0) * 4;
        let four = [i, i + 4, i + w * 4, i + w * 4 + 4];
        if four.iter().any(|k| self.rgba[*k + 3] != OPEN) {
            return None;
        }
        let four = four.map(|k| [0, 1, 2].map(|c| f32::from(self.rgba[k + c])));
        let rgb = mix(four, sx.fract() as f32, sy.fract() as f32);
        let off = self.off_at(x, y, w, h);
        Some([0, 1, 2].map(|c| rgb[c] + off[c]))
    }

    /// What it is off by there.
    fn off_at(&self, x: usize, y: usize, w: usize, h: usize) -> [f32; 4] {
        read(
            &self.off,
            self.small,
            (x as f32 + 0.5) / w as f32,
            (y as f32 + 0.5) / h as f32,
        )
    }

    /// The picture there, when what is around that spot is the same thing.
    fn fits(&self, x: usize, y: usize, w: usize, h: usize) -> Option<[f32; 3]> {
        let rgb = self.look(x, y, w, h)?;
        if self.off_at(x, y, w, h)[3] > UNLIKE {
            return None;
        }
        let (sx, sy) = moved(&self.map, x as f64, y as f64);
        let (u, v) = ((sx as f32 + 0.5) / w as f32, (sy as f32 + 0.5) / h as f32);
        let filled = self.came[(sy as usize * w + sx as usize) * 4 + 3] == HOLE;
        (filled || read(self.moving, self.small, u, v)[0] <= UNLIKE).then_some(rgb)
    }
}

/// One frame filled: the box, its new pixels, which are known (1 another frame, 2 painted, 3
/// another frame that shows something else around there) and how far the fill is from the picture around the hole.
struct Fill {
    at: [usize; 4],
    rgb: Vec<[f32; 3]>,
    known: Vec<u8>,
    seam: f32,
}

impl<'a> Work<'a> {
    fn new(shot: &'a Shot<'a>) -> Self {
        let (w, h, n) = (shot.w, shot.h, shot.len());
        let measured: Vec<Measured> = (0..n)
            .into_par_iter()
            .map(|i| Measured::new(shot.frame(i), w, h))
            .collect();
        let mut of = vec![(0, STILL)];
        let mut guess = STILL;
        for i in 1..n {
            let (stretch, before) = of[i - 1];
            match motion(&measured[i - 1], &measured[i], &guess) {
                Some(to) => {
                    guess = to;
                    of.push((stretch, times(&to, &before)));
                }
                None => {
                    guess = STILL;
                    of.push((stretch + 1, STILL));
                }
            }
        }
        drop(measured);
        let small = |i| Small::new(shot.frame(i), w, h);
        let mut work = Self {
            shot,
            of,
            small: (0..n).into_par_iter().map(small).collect(),
            moving: Vec::new(),
            patches: Vec::new(),
        };
        work.moving = (0..n).into_par_iter().map(|i| work.moving(i)).collect();
        work
    }

    /// The way from a frame to another of the same stretch, whose picture (or the painted one of
    /// it) is given.
    fn way<'b>(&'b self, at: usize, to: usize, rgba: &'b [u8]) -> Option<Way<'b>> {
        let map = self.map(at, to)?;
        Some(Way {
            off: self.off(at, to, &map),
            map,
            small: (self.small[at].w, self.small[at].h),
            moving: &self.moving[to],
            away: at.abs_diff(to) as f32,
            rgba,
            came: self.shot.frame(to),
        })
    }

    /// Frame `at`'s pixels to frame `to`'s, when both are in one stretch.
    fn map(&self, at: usize, to: usize) -> Option<Homography> {
        let (a, b) = (&self.of[at], &self.of[to]);
        if a.0 != b.0 {
            return None;
        }
        let (w, h) = (self.shot.w as f64, self.shot.h as f64);
        let s = w / 2.0;
        let center = [
            1.0 / s,
            0.0,
            0.5 / s - 1.0,
            0.0,
            1.0 / s,
            (0.5 - h / 2.0) / s,
            0.0,
            0.0,
            1.0,
        ];
        Some(times(
            &inverse(&center),
            &times(&times(&b.1, &inverse(&a.1)), &center),
        ))
    }

    /// What frame `to` is off by from frame `at` where both show the background (weight 1): its
    /// color, and how unlike it is once the light's own change is taken out.
    fn unlike(&self, at: usize, to: usize, map: &Homography) -> Option<(Vec<[f32; 4]>, Vec<f32>)> {
        let (own, other) = (&self.small[at], &self.small[to]);
        let (w, h) = (self.shot.w as f64, self.shot.h as f64);
        let mut off = vec![[0f32; 4]; own.w * own.h];
        let mut weight = vec![0f32; own.w * own.h];
        let mut all: [Vec<f32>; 3] = Default::default();
        for (k, cell) in off.iter_mut().enumerate().filter(|(k, _)| own.open[*k]) {
            let u = ((k % own.w) as f64 + 0.5) / own.w as f64;
            let v = ((k / own.w) as f64 + 0.5) / own.h as f64;
            let (x, y) = moved(map, u * w - 0.5, v * h - 0.5);
            if let Some(rgb) = other.at((x + 0.5) / w, (y + 0.5) / h) {
                for c in 0..3 {
                    cell[c] = own.rgb[k][c] - rgb[c];
                    all[c].push(cell[c]);
                }
                weight[k] = 1.0;
            }
        }
        if all[0].is_empty() {
            return None;
        }
        let light = all.map(|mut v| {
            let mid = v.len() / 2;
            *v.select_nth_unstable_by(mid, f32::total_cmp).1
        });
        for (cell, _) in off.iter_mut().zip(&weight).filter(|(_, w)| **w > 0.0) {
            cell[3] = (0..3).fold(0.0, |most, c| f32::max(most, (cell[c] - light[c]).abs()));
            if cell[3] > UNLIKE {
                // Another thing's color says nothing of the light.
                cell[..3].copy_from_slice(&light);
            }
        }
        Some((off, weight))
    }

    /// What frame `to` is off by from frame `at`, spread over what the figure hides.
    fn off(&self, at: usize, to: usize, map: &Homography) -> Vec<[f32; 4]> {
        let Small { w, h, .. } = self.small[at];
        match self.unlike(at, to, map) {
            Some((off, weight)) => spread(off, weight, w, h),
            // Nothing says it is the same place.
            None => vec![[0.0, 0.0, 0.0, 255.0]; w * h],
        }
    }

    /// Where a frame shows something that moves on its own (another figure, a thrown thing): it
    /// is unlike both the frame before and the one after. It says nothing of the background.
    fn moving(&self, at: usize) -> Vec<[f32; 1]> {
        let Small { w, h, .. } = self.small[at];
        let (mut least, mut weight) = (vec![[255f32]; w * h], vec![0f32; w * h]);
        for to in [at.checked_sub(1), Some(at + 1)].into_iter().flatten() {
            let map = (to < self.of.len()).then(|| self.map(at, to)).flatten();
            let Some((off, known)) = map.and_then(|map| self.unlike(at, to, &map)) else {
                continue;
            };
            for k in (0..w * h).filter(|k| known[*k] > 0.0) {
                least[k][0] = least[k][0].min(off[k][3]);
                weight[k] = 1.0;
            }
        }
        if weight.iter().all(|v| *v == 0.0) {
            return vec![[0.0]; w * h];
        }
        for (cell, _) in least.iter_mut().zip(&weight).filter(|(_, w)| **w == 0.0) {
            cell[0] = 0.0;
        }
        spread(least, weight, w, h)
    }

    fn sides(&self, at: usize) -> [Vec<Way<'_>>; 2] {
        [false, true].map(|forward| {
            beside(at, self.of.len(), forward)
                .into_iter()
                .filter_map(|to| self.way(at, to, self.shot.frame(to)))
                .collect()
        })
    }

    /// The spots of frame `at` (every 6th pixel) no other frame shows.
    fn unseen(&self, at: usize) -> Vec<(usize, usize)> {
        let (w, h) = (self.shot.w, self.shot.h);
        let (frame, sides) = (self.shot.frame(at), self.sides(at));
        (0..h)
            .step_by(6)
            .flat_map(|y| (0..w).step_by(6).map(move |x| (x, y)))
            .filter(|(x, y)| frame[(y * w + x) * 4 + 3] == HOLE)
            .filter(|(x, y)| !(sides.iter().flatten()).any(|way| way.fits(*x, *y, w, h).is_some()))
            .collect()
    }

    fn painted(&self, at: usize) -> Vec<Way<'_>> {
        (self.patches.iter())
            .filter_map(|p| self.way(at, p.of, &p.rgba))
            .collect()
    }

    fn hole(&self, at: usize) -> Vec<u8> {
        (self.shot.frame(at).as_chunks::<4>().0.iter())
            .map(|p| if p[3] == HOLE { HOLE } else { OPEN })
            .collect()
    }

    /// Fills the hole of frame `at` with what the other frames (and the painted ones) show there.
    fn fill(&self, at: usize, hole: &[u8]) -> Option<Fill> {
        let (w, h) = (self.shot.w, self.shot.h);
        let b = box_of(hole, w, h, RING + 2)?;
        let (bw, bh) = (b[2] - b[0], b[3] - b[1]);
        let near = crate::cutout_matte::grow(hole, w, h, RING as f64);
        let sides = self.sides(at);
        let patches = self.painted(at);
        let frame = self.shot.frame(at);
        let mut cells = vec![([0f32; 3], 0u8); bw * bh];
        cells
            .par_chunks_mut(bw)
            .enumerate()
            .for_each(|(row, cells)| {
                let y = b[1] + row;
                for (column, cell) in cells.iter_mut().enumerate() {
                    let x = b[0] + column;
                    if near[y * w + x] == 0 {
                        continue;
                    }
                    let (mut sum, mut weight) = ([0f32; 3], 0f32);
                    for side in &sides {
                        if let Some((rgb, away)) =
                            (side.iter()).find_map(|way| Some((way.fits(x, y, w, h)?, way.away)))
                        {
                            let k = 1.0 / (away * away);
                            weight += k;
                            sum = [0, 1, 2].map(|c| sum[c] + rgb[c] * k);
                        }
                    }
                    if weight > 0.0 {
                        *cell = (sum.map(|v| v / weight), 1);
                    } else if let Some(rgb) = patches.iter().find_map(|way| way.fits(x, y, w, h)) {
                        *cell = (rgb, 2);
                    } else if let Some((rgb, _)) = (sides.iter().flatten())
                        .filter_map(|way| Some((way.look(x, y, w, h)?, way.off_at(x, y, w, h)[3])))
                        .min_by(|a, b| a.1.total_cmp(&b.1))
                    {
                        *cell = (rgb, 3);
                    }
                }
            });
        // The fill meets the picture: what it is off by around the hole spreads inward.
        let own = |x: usize, y: usize| {
            let i = ((b[1] + y) * w + b[0] + x) * 4;
            [0, 1, 2].map(|c| f32::from(frame[i + c]))
        };
        let (mut off, mut weight) = (vec![[0f32; 3]; bw * bh], vec![0f32; bw * bh]);
        let (mut seam, mut ring) = (0f32, 0f32);
        for y in 0..bh {
            for x in 0..bw {
                let (k, i) = (y * bw + x, (b[1] + y) * w + b[0] + x);
                if near[i] == 0 || frame[i * 4 + 3] != OPEN || cells[k].1 == 0 {
                    continue;
                }
                let real = own(x, y);
                off[k] = [0, 1, 2].map(|c| real[c] - cells[k].0[c]);
                if off[k].iter().any(|v| v.abs() > UNLIKE) {
                    off[k] = [0.0; 3];
                    seam += UNLIKE;
                    ring += 1.0;
                    continue;
                }
                weight[k] = 1.0;
                seam += off[k].iter().map(|v| v.abs()).sum::<f32>() / 3.0;
                ring += 1.0;
            }
        }
        if weight.contains(&1.0) {
            let off = spread(off, weight, bw, bh);
            for (cell, off) in cells.iter_mut().zip(off).filter(|(cell, _)| cell.1 > 0) {
                cell.0 = [0, 1, 2].map(|c| cell.0[c] + off[c]);
            }
        }
        // What is still missing is a smooth mix of everything around it, until it is painted.
        let inside = |k: usize| hole[(b[1] + k / bw) * w + b[0] + k % bw] == HOLE;
        if (0..bw * bh).any(|k| inside(k) && cells[k].1 == 0) {
            let open = |k: usize| frame[((b[1] + k / bw) * w + b[0] + k % bw) * 4 + 3] == OPEN;
            let known = |k: usize| open(k) || inside(k) && cells[k].1 > 0;
            // Who stands beside the hole adds nothing (`spread` wants a value times its weight).
            let value = (0..bw * bh).map(|k| match (known(k), inside(k)) {
                (false, _) => [0.0; 3],
                (true, false) => own(k % bw, k / bw),
                (true, true) => cells[k].0,
            });
            let weight = (0..bw * bh).map(|k| if known(k) { 1.0 } else { 0.0 });
            let smooth = spread(value.collect(), weight.collect(), bw, bh);
            for k in 0..bw * bh {
                if inside(k) && cells[k].1 == 0 {
                    cells[k].0 = smooth[k];
                }
            }
        }
        Some(Fill {
            at: b,
            rgb: cells.iter().map(|c| c.0).collect(),
            known: cells.iter().map(|c| c.1).collect(),
            seam: if ring > 0.0 { seam / ring } else { 0.0 },
        })
    }

    /// Frame `at` with its hole filled. Its alpha still marks the pixels nothing is known of yet.
    fn whole(&self, at: usize) -> (Vec<u8>, Option<Fill>) {
        let w = self.shot.w;
        let mut rgba = self.shot.frame(at).to_vec();
        let hole = self.hole(at);
        let fill = self.fill(at, &hole);
        if let Some(fill) = &fill {
            let bw = fill.at[2] - fill.at[0];
            for (k, cell) in fill.rgb.iter().enumerate() {
                let i = (fill.at[1] + k / bw) * w + fill.at[0] + k % bw;
                if hole[i] == HOLE {
                    let [r, g, b] = cell.map(|v| v.round().clamp(0.0, 255.0) as u8);
                    let left = if matches!(fill.known[k], 1 | 2) {
                        OPEN
                    } else {
                        HOLE
                    };
                    rgba[i * 4..i * 4 + 4].copy_from_slice(&[r, g, b, left]);
                }
            }
        }
        (rgba, fill)
    }

    /// Paints what no frame shows, in the frame that misses most of it, until none misses much.
    fn paint(&mut self, painter: &mut Painter, filled: &mut Filled) {
        let (w, h) = (self.shot.w, self.shot.h);
        let mut unseen: Vec<_> = (0..self.of.len())
            .into_par_iter()
            .map(|i| self.unseen(i))
            .collect();
        let enough = (MISSING * (w * h) as f64 / 36.0).ceil() as usize;
        while filled.painted < MAX_PAINTED {
            let most = (unseen.iter().enumerate()).max_by_key(|(_, spots)| spots.len());
            let Some((at, _)) = most.filter(|(_, spots)| spots.len() >= enough) else {
                return;
            };
            let (mut rgba, _) = self.whole(at);
            // One pixel more, so nothing is left between two sources.
            let unknown: Vec<u8> = (rgba.as_chunks::<4>().0.iter())
                .map(|p| if p[3] == HOLE { HOLE } else { OPEN })
                .collect();
            let mut mask = crate::cutout_matte::grow(&unknown, w, h, 2.0);
            for (m, hole) in mask.iter_mut().zip(self.hole(at)) {
                *m = (*m).min(hole);
            }
            let Some(area) = box_of(&mask, w, h, 0) else {
                return;
            };
            let [x0, y0, x1, y1] = around(area, w, h);
            let (cw, ch) = (x1 - x0, y1 - y0);
            let cut: Vec<usize> = (y0..y1)
                .flat_map(|y| (x0..x1).map(move |x| y * w + x))
                .collect();
            let part: Vec<u8> = (cut.iter())
                .flat_map(|i| [rgba[i * 4], rgba[i * 4 + 1], rgba[i * 4 + 2]])
                .collect();
            let part_mask: Vec<bool> = cut.iter().map(|i| mask[*i] > 0).collect();
            // What moves on its own is hidden from the model too, or it goes on in the hole.
            let small = (self.small[at].w, self.small[at].h);
            let loose = |i: usize| {
                let (u, v) = ((i % w) as f32 + 0.5, (i / w) as f32 + 0.5);
                read(&self.moving[at], small, u / w as f32, v / h as f32)[0] > UNLIKE
            };
            let hidden: Vec<bool> = (cut.par_iter().zip(&part_mask))
                .map(|(i, m)| *m || rgba[i * 4 + 3] == STAYS || loose(*i))
                .collect();
            let painted = match painter(cw, ch, &part, &hidden) {
                Ok(painted) if painted.len() == part.len() => painted,
                Ok(_) => return,
                Err(why) => {
                    filled.unpainted = Some(why);
                    return;
                }
            };
            // Only the hole is shown from it: outside, the picture's own frames are nearer.
            for (k, i) in cut.iter().enumerate().filter(|(k, _)| part_mask[*k]) {
                rgba[i * 4..i * 4 + 3].copy_from_slice(&painted[k * 3..k * 3 + 3]);
                rgba[i * 4 + 3] = OPEN;
            }
            filled.painted += 1;
            self.patches.push(Patch { of: at, rgba });
            unseen[at].clear();
            let patch = &self.patches[self.patches.len() - 1];
            unseen.par_iter_mut().enumerate().for_each(|(i, spots)| {
                if let Some(way) = (!spots.is_empty())
                    .then(|| self.way(i, patch.of, &patch.rgba))
                    .flatten()
                {
                    spots.retain(|(x, y)| way.fits(*x, *y, w, h).is_none());
                }
            });
        }
    }
}

/// The part of the picture the model sees around what it paints: nearly twice as wide, and never
/// less than the 512 pixels it works on.
fn around([x0, y0, x1, y1]: [usize; 4], w: usize, h: usize) -> [usize; 4] {
    let side = |a: usize, b: usize, whole: usize| {
        let size = ((b - a) * 9 / 5).max(512).min(whole);
        let from = ((a + b) / 2).saturating_sub(size / 2).min(whole - size);
        (from, from + size)
    };
    let ((ax, bx), (ay, by)) = (side(x0, x1, w), side(y0, y1, h));
    [ax, ay, bx, by]
}

/// Fills every frame's hole and hands the finished frames on in order, opaque.
fn fill(
    shot: &Shot,
    painter: &mut Painter,
    mut done: impl FnMut(&[u8]) -> Result<(), String>,
) -> Result<Filled, String> {
    let mut filled = Filled::default();
    let count = shot.len();
    if count == 0 {
        return Ok(filled);
    }
    let mut work = Work::new(shot);
    work.paint(painter, &mut filled);
    // A few frames at a time, each on its own thread, so only those are held.
    let frames: Vec<usize> = (0..count).collect();
    for some in frames.chunks(8) {
        let wholes: Vec<_> = some.par_iter().map(|at| work.whole(*at)).collect();
        for (at, (mut rgba, fill)) in some.iter().zip(wholes) {
            let hole = work.hole(*at);
            for alpha in rgba.iter_mut().skip(3).step_by(4) {
                *alpha = 255;
            }
            if let Some(fill) = fill {
                let bw = fill.at[2] - fill.at[0];
                for (k, known) in fill.known.iter().enumerate() {
                    if hole[(fill.at[1] + k / bw) * shot.w + fill.at[0] + k % bw] == HOLE {
                        filled.hole += 1;
                        filled.seen += u64::from(*known == 1);
                    }
                }
                if fill.seam > SEAM {
                    filled.rough.push(*at);
                }
            }
            done(&rgba)?;
        }
    }
    Ok(filled)
}

/// A frame (BGRA) with its hole, from where its figure is. Its alpha says who else is there
/// (`mark_others`): the hole stops at them.
pub(crate) fn holed(bgra: &[u8], matte: &[u8], w: usize, h: usize) -> Vec<u8> {
    let others: Vec<u8> = bgra.as_chunks::<4>().0.iter().map(|p| 255 - p[3]).collect();
    let mut marks = hole_of(matte, w, h);
    if others.iter().any(|v| *v > 0) {
        let near = crate::cutout_matte::grow(&others, w, h, reach(w, h));
        for (mark, (other, near)) in marks.iter_mut().zip(others.iter().zip(&near)) {
            if *other >= 128 || *mark == OPEN && *near > 0 {
                *mark = STAYS;
            }
        }
    }
    let mut rgba = Vec::with_capacity(bgra.len());
    for (p, mark) in bgra.as_chunks::<4>().0.iter().zip(marks) {
        rgba.extend([p[2], p[1], p[0], mark]);
    }
    rgba
}

/// Writes who else is in a frame (their matte) into its alpha, for `holed`; None: no one.
pub(crate) fn mark_others(bgra: &mut [u8], others: Option<&[u8]>) {
    for (i, p) in bgra.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        p[3] = 255 - others.map_or(0, |o| o[i]);
    }
}

/// Takes a clip's frames with their holes one by one and gives them back without the figure, a
/// shot at a time. The frames of a shot wait in a file, as every one may show what another hides.
pub(crate) struct Backdrop<'a> {
    w: usize,
    h: usize,
    file: PathBuf,
    writer: Option<BufWriter<std::fs::File>>,
    waiting: usize,
    /// Frames given back so far.
    given: usize,
    painter: Box<Painter<'a>>,
    pub filled: Filled,
}

impl<'a> Backdrop<'a> {
    pub fn new(w: usize, h: usize, file: PathBuf, painter: Box<Painter<'a>>) -> Self {
        Self {
            w,
            h,
            file,
            writer: None,
            waiting: 0,
            given: 0,
            painter,
            filled: Filled::default(),
        }
    }

    /// The next frame (`holed`).
    pub fn push(&mut self, rgba: &[u8], out: &mut dyn Write) -> Result<(), String> {
        let kept = |e: std::io::Error| format!("the frames could not be kept: {e}");
        if self.writer.is_none() {
            let file = std::fs::File::create(&self.file).map_err(kept)?;
            self.writer = Some(BufWriter::new(file));
        }
        if let Some(writer) = self.writer.as_mut() {
            writer.write_all(rgba).map_err(kept)?;
        }
        self.waiting += 1;
        if self.waiting >= TOGETHER {
            self.shot_ends(out)?;
        }
        Ok(())
    }

    /// A frame the figure is not looked for in: nothing is shown there.
    pub fn skip(&mut self, out: &mut dyn Write) -> Result<(), String> {
        self.given += 1;
        out.write_all(&vec![0; self.w * self.h * 4])
            .map_err(|e| format!("FFmpeg stopped taking frames: {e}"))
    }

    /// The shot is over: its frames are filled and written.
    pub fn shot_ends(&mut self, out: &mut dyn Write) -> Result<(), String> {
        let Some(writer) = self.writer.take() else {
            return Ok(());
        };
        let kept = |e: std::io::Error| format!("the frames could not be kept: {e}");
        writer.into_inner().map_err(|e| kept(e.into_error()))?;
        let file = std::fs::File::open(&self.file).map_err(kept)?;
        // SAFETY: the file is this run's own, written above and not touched again until it is
        // unmapped at the end of this function.
        let frames = unsafe { memmap2::Mmap::map(&file) }.map_err(kept)?;
        let shot = Shot {
            w: self.w,
            h: self.h,
            frames: &frames,
        };
        let filled = fill(&shot, &mut *self.painter, |rgba| {
            out.write_all(rgba)
                .map_err(|e| format!("FFmpeg stopped taking frames: {e}"))
        })?;
        drop(frames);
        let _ = std::fs::remove_file(&self.file);
        let total = &mut self.filled;
        total.hole += filled.hole;
        total.seen += filled.seen;
        total.painted += filled.painted;
        total.unpainted = total.unpainted.take().or(filled.unpainted);
        total
            .rough
            .extend(filled.rough.iter().map(|at| at + self.given));
        self.given += self.waiting;
        self.waiting = 0;
        Ok(())
    }
}

/// LaMa (Apache-2.0, 208 MB): paints a hole from what is around it.
pub(crate) const PAINTER: LocalModel = LocalModel {
    key: "painter",
    title: "Background painter",
    does: "Fills in what was behind someone who is cut out.",
    name: "the painting model",
    folder: "hf/Carve/LaMa-ONNX",
    setting: "KINO_PAINT_DOWNLOAD",
    library: true,
    files: &[(
        "",
        WhisperModelSpec {
            file: "lama_fp32.onnx",
            url: "https://huggingface.co/Carve/LaMa-ONNX/resolve/main/lama_fp32.onnx",
            bytes: 208_044_816,
            sha256: "1faef5301d78db7dda502fe59966957ec4b79dd64e16f03ed96913c7a4eb68d6",
        },
    )],
};

/// Paints with the model under a data folder. Loading it takes seconds, so that starts now, beside
/// the frames being cut out, and the first hole waits for what is left of it.
pub(crate) fn painter(data_dir: Result<PathBuf, String>) -> Box<Painter<'static>> {
    let loading = std::thread::spawn(move || {
        let data_dir = data_dir?;
        let runtime = OnnxRuntimeManager::new().with_search_root(data_dir.clone());
        let file = PAINTER.home(&data_dir).join(PAINTER.files[0].1.file);
        Inpainter::load(&runtime, &file).map_err(|e| e.to_string())
    });
    let mut loading = Some(loading);
    let mut loaded = Err("the painting model is not loaded".to_string());
    Box::new(move |w, h, rgb, mask| {
        if let Some(loading) = loading.take() {
            loaded = loading
                .join()
                .unwrap_or_else(|_| Err("the painting model did not load".into()));
        }
        let model = loaded.as_mut().map_err(|e| e.clone())?;
        model.paint(w, h, rgb, mask).map_err(|e| e.to_string())
    })
}

/// The fill for the kept facts: the spans that may show are [from, to] in file seconds.
pub(crate) fn facts(filled: &Filled, first: usize, fps: f64) -> Value {
    let mut rough: Vec<[usize; 2]> = Vec::new();
    for at in &filled.rough {
        match rough.last_mut().filter(|span| *at <= span[1] + 3) {
            Some(span) => span[1] = *at,
            None => rough.push([*at, *at]),
        }
    }
    let second = |at: usize| ((first + at) as f64 / fps * 1000.0).round() / 1000.0;
    let seen = filled.seen as f64 / filled.hole.max(1) as f64;
    json!({
        "seen": (seen * 1000.0).round() / 1000.0, "painted": filled.painted,
        "unpainted": filled.unpainted, "hole": filled.hole,
        "rough": rough.iter().take(20).map(|s| s.map(second)).collect::<Vec<_>>(),
    })
}

/// The receipt's words for the fill; `scene` gives the scene second of a file second.
pub(crate) fn note(
    filled: &Value,
    name: &str,
    clip: &str,
    scene: impl Fn(f64) -> Option<f64>,
) -> String {
    if filled["hole"] == 0 {
        return String::new();
    }
    let seen = filled["seen"].as_f64().unwrap_or(0.0) * 100.0;
    let painted = filled["painted"].as_u64().unwrap_or(0);
    let mut note = format!(
        "; {}% of what the subject hid is the real background from other frames of the shot",
        if seen > 99.0 && seen < 100.0 {
            99.0
        } else {
            seen.round()
        }
    );
    if painted > 0 {
        note.push_str(&format!(
            ", the rest was painted in {painted} frame{} and carried to the others",
            if painted == 1 { "" } else { "s" }
        ));
    } else if seen < 99.5 {
        note.push_str(", the rest is a blur of what is around it");
    }
    if let Some(why) = filled["unpainted"].as_str() {
        note.push_str(&format!(
            " ({}: the same call paints it once that is solved)",
            why.trim_end_matches('.')
        ));
    }
    let spans: Vec<String> = (filled["rough"].as_array().into_iter().flatten())
        .filter_map(|span| Some([scene(span[0].as_f64()?)?, scene(span[1].as_f64()?)?]))
        .map(|span| span.map(|t| (t * 100.0).round() / 100.0))
        .take(4)
        .map(|[from, to]| format!("{from}-{to} s"))
        .collect();
    if !spans.is_empty() {
        note.push_str(&format!(
            "; the fill may show at {} (the light or the background changes there): look",
            spans.join(", ")
        ));
    }
    note.push_str(&format!(
        "; \"{name}\" hides \"{clip}\" (which still gives the sound). A shadow or reflection left behind goes with keep:[{{box:[x, y, w, h]}}] in % of the clip; the subject itself comes from cut_out {{layer:\"{clip}\"}}, then move, resize, delay or repeat it over this"
    ));
    note
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 320;
    const H: usize = 180;

    /// A wall with soft uneven spots, seen by a camera that pans, turns a little and closes in.
    fn wall(x: f64, y: f64) -> [u8; 3] {
        let v = (x * 0.071).sin() * (y * 0.093).cos() * 45.0
            + (x * 0.19 + y * 0.13).sin() * 25.0
            + (x * 0.031 - y * 0.047).cos() * 40.0;
        [130.0 + v, 120.0 + v * 0.8, 100.0 - v * 0.6].map(|c| c.clamp(0.0, 255.0) as u8)
    }

    fn frame(i: usize, pan: f64) -> Vec<u8> {
        let t = i as f64;
        let (sin, cos) = (t * 0.002).sin_cos();
        let zoom = 1.0 - t * 0.002;
        let mut out = Vec::with_capacity(W * H * 3);
        for y in 0..H {
            for x in 0..W {
                let (cx, cy) = ((x as f64 - 160.0) * zoom, (y as f64 - 90.0) * zoom);
                let at = (
                    cx * cos - cy * sin + 400.0 + t * pan,
                    cx * sin + cy * cos + 300.0,
                );
                out.extend(wall(at.0, at.1));
            }
        }
        out
    }

    /// The shot with a flat figure in the middle, and how far each frame given back is from the
    /// real wall (the mean difference in the hole).
    fn filled(pan: f64, painter: &mut Painter) -> (Filled, Vec<f64>) {
        let clean: Vec<Vec<u8>> = (0..24).map(|i| frame(i, pan)).collect();
        let figure = |k: usize| (130..190).contains(&(k % W)) && (50..150).contains(&(k / W));
        let matte: Vec<u8> = (0..W * H)
            .map(|k| if figure(k) { 255 } else { 0 })
            .collect();
        let folder = std::env::temp_dir().join(format!("kino-backdrop-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&folder).unwrap();
        let mut out = Vec::new();
        let mut backdrop = Backdrop::new(W, H, folder.join("frames"), Box::new(painter));
        for rgb in &clean {
            let bgra: Vec<u8> = (rgb.as_chunks::<3>().0.iter().enumerate())
                .flat_map(|(k, p)| match figure(k) {
                    true => [255, 0, 255, 255],
                    false => [p[2], p[1], p[0], 255],
                })
                .collect();
            backdrop
                .push(&holed(&bgra, &matte, W, H), &mut out)
                .unwrap();
        }
        backdrop.shot_ends(&mut out).unwrap();
        std::fs::remove_dir_all(&folder).unwrap();
        let off = (out.chunks(W * H * 4).zip(&clean)).map(|(rgba, real)| {
            assert!(rgba.iter().skip(3).step_by(4).all(|a| *a == 255));
            let of = |k: usize| (0..3).map(move |c| (k * 4 + c, k * 3 + c));
            let sum: f64 = ((0..W * H).filter(|k| figure(*k)).flat_map(of))
                .map(|(a, b)| f64::from(rgba[a].abs_diff(real[b])))
                .sum();
            sum / (60.0 * 100.0 * 3.0)
        });
        (backdrop.filled, off.collect())
    }

    #[test]
    fn a_moving_camera_shows_what_is_behind_the_figure() {
        let (report, off) = filled(8.0, &mut |_, _, _, _| Err("no model".into()));
        assert_eq!(
            (report.seen, report.painted),
            (report.hole, 0),
            "{report:?}"
        );
        assert_eq!((off.len(), report.rough.len()), (24, 0));
        assert!(off.iter().all(|v| *v < 2.0), "off the real wall by {off:?}");
    }

    #[test]
    fn who_stands_beside_the_figure_stays_whole() {
        // The figure is x 130 to 190; someone touches it from 190 to 230.
        let within = |k: usize, a, b| (a..b).contains(&(k % W)) && (50..150).contains(&(k / W));
        let matte: Vec<u8> = (0..W * H)
            .map(|k| u8::from(within(k, 130, 190)) * 255)
            .collect();
        let others: Vec<u8> = (0..W * H)
            .map(|k| u8::from(within(k, 190, 230)) * 255)
            .collect();
        let mut bgra: Vec<u8> = (0..W * H)
            .flat_map(|k| match (within(k, 130, 190), within(k, 190, 230)) {
                (true, _) => [255, 0, 255, 255],
                (_, true) => [10, 20, 200, 255],
                _ => [90, 90, 90, 255],
            })
            .collect();
        mark_others(&mut bgra, Some(&others));
        let folder = std::env::temp_dir().join(format!("kino-beside-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&folder).unwrap();
        let mut hidden = 0;
        let painter = |_: usize, _: usize, rgb: &[u8], mask: &[bool]| {
            hidden = (rgb.as_chunks::<3>().0.iter().zip(mask))
                .filter(|(p, m)| **p == [200, 20, 10] && !**m)
                .count();
            Ok([90, 90, 90].repeat(mask.len()))
        };
        let mut out = Vec::new();
        let mut backdrop = Backdrop::new(W, H, folder.join("frames"), Box::new(painter));
        backdrop
            .push(&holed(&bgra, &matte, W, H), &mut out)
            .unwrap();
        backdrop.shot_ends(&mut out).unwrap();
        drop(backdrop);
        std::fs::remove_dir_all(&folder).unwrap();
        let bad = |a, b, color: [u8; 3]| {
            (out.as_chunks::<4>().0.iter().enumerate())
                .filter(|(k, p)| within(*k, a, b) && (0..3).any(|c| p[c].abs_diff(color[c]) > 3))
                .count()
        };
        assert_eq!(bad(190, 230, [200, 20, 10]), 0, "the other person changed");
        assert_eq!(bad(130, 190, [90, 90, 90]), 0, "the figure is not gone");
        assert_eq!(hidden, 0, "the model saw the other person");

        // Without the model the hole is a smooth mix of the wall, and the person adds nothing to it.
        let folder = std::env::temp_dir().join(format!("kino-beside-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&folder).unwrap();
        let painter = |_: usize, _: usize, _: &[u8], _: &[bool]| Err("no model".to_string());
        let mut mixed = Vec::new();
        let mut backdrop = Backdrop::new(W, H, folder.join("frames"), Box::new(painter));
        let frame = holed(&bgra, &matte, W, H);
        backdrop.push(&frame, &mut mixed).unwrap();
        backdrop.shot_ends(&mut mixed).unwrap();
        drop(backdrop);
        std::fs::remove_dir_all(&folder).unwrap();
        let most = (mixed.as_chunks::<4>().0.iter().enumerate())
            .filter(|(k, _)| within(*k, 130, 190))
            .flat_map(|(_, p)| p[..3].iter().map(|c| c.abs_diff(90)))
            .max();
        assert!(most < Some(4), "the mix is off by {most:?}");
    }

    #[test]
    fn what_no_frame_shows_is_painted_once_and_carried() {
        let mut asked = 0;
        let (report, off) = filled(0.2, &mut |_, _, rgb: &[u8], mask: &[bool]| {
            asked += 1;
            assert!(mask.iter().any(|m| *m));
            let mut out = rgb.to_vec();
            for (k, cell) in out.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                if mask[k] {
                    *cell = [130, 120, 100];
                }
            }
            Ok(out)
        });
        assert_eq!(asked, report.painted);
        assert!((1..=3).contains(&report.painted), "{report:?}");
        assert!(report.seen < report.hole);
        assert!(off.iter().all(|v| *v < 60.0), "{off:?}");
    }
}
