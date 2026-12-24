//! The fine edge of a drawn figure. A second model redraws the edge of the rough shape at full
//! size; what it changes far from that edge is put back. A drawing has no wide see-through areas,
//! so each one becomes solid or empty, and soft edge pixels take the color of the figure beside
//! them, so that nothing of the old background shows.
//!
//! The model is dreMaz' refiner (MIT), which starts from one by SkyTNT (Apache-2.0): see
//! THIRD_PARTY_NOTICES.

use std::path::Path;

use rayon::prelude::*;

use crate::core_model::{Area, Halves, Model, scaled};
use crate::cutout_matte::box_blur;
use crate::drawn_shapes::SMALL;
use crate::mask_parts::{Parts, narrow, widen};

/// The first pass sees the picture this long inside a square of `ROUGH.1`, the second larger.
const ROUGH: Pass = (720, 768);
const FINE: Pass = (1024, 1024);
/// The model may move the edge this far (in pixels of the small shape).
const REACH: f64 = 7.0;
/// Inside the edge the model takes nothing away where the rough shape is at least this sure (at 0.9
/// it dropped a dress for some frames).
const FIRM: f32 = 0.55;
/// What the model adds goes when it is this close to the color of the wall beside it (of 255).
const WALL: f32 = 8.0;
/// Room around the figure in what the model sees (in pixels of the small shape).
pub(crate) const ROOM: usize = 29;
/// Sizes below are for a picture this long.
const FULL: f64 = 2.0 * SMALL as f64;

type Pass = (usize, usize);
type Size = (usize, usize);

pub(crate) struct Refiner(Model);

impl Refiner {
    pub fn open(helper: &Path, package: &Path) -> Result<Self, String> {
        Model::open(helper, package).map(Self)
    }

    /// The model's shape in `area` of a picture (4 bytes a pixel), from the rough one there.
    pub fn redraw(
        &mut self,
        picture: &[u8],
        w: usize,
        area: Area,
        rough: &[f32],
    ) -> Result<Vec<f32>, String> {
        let first = self.pass(picture, w, area, rough, ROUGH)?;
        let mut shape = self.pass(picture, w, area, &first, FINE)?;
        // A harder step from empty to solid than the model gives.
        shape
            .par_iter_mut()
            .for_each(|v| *v = ((*v - 0.5) * 3.0 + 0.5).clamp(0.0, 1.0));
        Ok(shape)
    }

    fn pass(
        &mut self,
        picture: &[u8],
        w: usize,
        area: Area,
        rough: &[f32],
        (long, side): Pass,
    ) -> Result<Vec<f32>, String> {
        let (from, to) = (area.size(), area.fitted(long));
        let mut square = vec![0u8; side * side * 4];
        scaled::<4>(picture, w, area, to, &mut square, side);
        let bytes: Vec<u8> = rough.iter().map(|v| (v * 255.0) as u8).collect();
        let mut mask = vec![0u8; side * side];
        scaled::<1>(&bytes, from.0, Area::whole(from), to, &mut mask, side);
        for (pixel, mask) in square.as_chunks_mut::<4>().0.iter_mut().zip(&mask) {
            pixel[3] = if *mask > 127 { 255 } else { 0 };
        }
        let [shape] = self.0.ask::<1>(side, &square)?;
        Ok(smoothly(&shape, side, to, from))
    }
}

/// The top left `from` of a square of values, brought to size `to` with smooth (cubic) steps.
fn smoothly(shape: &Halves, side: usize, from: Size, to: Size) -> Vec<f32> {
    // Which values each new one is made of, and how much of each.
    let steps = |from: usize, to: usize| -> Vec<([usize; 4], [f32; 4])> {
        let bend = |d: f64| match d.abs() {
            d if d < 1.0 => (1.5 * d - 2.5) * d * d + 1.0,
            d if d < 2.0 => ((-0.5 * d + 2.5) * d - 4.0) * d + 2.0,
            _ => 0.0,
        };
        (0..to)
            .map(|i| {
                let at = (i as f64 + 0.5) * from as f64 / to as f64 - 0.5;
                let near = [-1.0, 0.0, 1.0, 2.0].map(|d| at.floor() + d);
                let last = (from - 1) as f64;
                (
                    near.map(|v| v.clamp(0.0, last) as usize),
                    near.map(|v| bend(v - at) as f32),
                )
            })
            .collect()
    };
    let (columns, rows) = (steps(from.0, to.0), steps(from.1, to.1));
    let mut wide = vec![0f32; to.0 * from.1];
    (wide.par_chunks_exact_mut(to.0).enumerate()).for_each(|(y, out)| {
        let row: Vec<f32> = (0..from.0).map(|x| shape.at(y * side + x)).collect();
        for (out, (at, share)) in out.iter_mut().zip(&columns) {
            *out = (0..4).map(|k| row[at[k]] * share[k]).sum();
        }
    });
    let mut out = vec![0f32; to.0 * to.1];
    (out.par_chunks_exact_mut(to.0).zip(rows)).for_each(|(out, (at, share))| {
        let rows = at.map(|y| &wide[y * to.0..(y + 1) * to.0]);
        for (x, out) in out.iter_mut().enumerate() {
            let value: f32 = (0..4).map(|k| rows[k][x] * share[k]).sum();
            *out = value.clamp(0.0, 1.0);
        }
    });
    out
}

/// The small shape at the picture's size, 0 to 1, in `area` of it.
pub(crate) fn larger(shape: &[u8], (w, h): Size, full: Size, area: Area) -> Vec<f32> {
    let steps = |from: usize, to: usize| {
        move |i: usize| {
            let at =
                ((i as f32 + 0.5) * from as f32 / to as f32 - 0.5).clamp(0.0, (from - 1) as f32);
            (at as usize, (at as usize + 1).min(from - 1), at.fract())
        }
    };
    let (column, row) = (steps(w, full.0), steps(h, full.1));
    let mut out = vec![0f32; area.size().0 * area.size().1];
    (out.par_chunks_exact_mut(area.size().0).enumerate()).for_each(|(y, out)| {
        let (above, below, low) = row(area.y0 + y);
        for (x, out) in out.iter_mut().enumerate() {
            let (left, right, late) = column(area.x0 + x);
            let at = |y: usize, x: usize| f32::from(shape[y * w + x]);
            let across = |y: usize| at(y, left) + (at(y, right) - at(y, left)) * late;
            *out = (across(above) + (across(below) - across(above)) * low) / 255.0;
        }
    });
    out
}

/// The redrawn shape without its faults: `rough` is the small rough shape, `area` where the
/// redrawn one lies in the full picture.
pub(crate) fn cleaned(
    redrawn: Vec<f32>,
    picture: &[u8],
    rough: &[u8],
    small: Size,
    full: Size,
    area: Area,
) -> Vec<f32> {
    let size @ (w, h) = area.size();
    let scale = full.0.max(full.1) as f64 / FULL;
    let mut shape = redrawn;
    let guide = larger(rough, small, full, area);
    let outside = limit(&mut shape, rough, small, full, area);
    let added = |i: usize| !outside[i] && guide[i] < 0.5;
    from_nearest(
        size,
        |i| outside[i],
        added,
        |i, wall| {
            if like_the_wall(picture, full, area, i, wall) {
                shape[i] = 0.0;
            }
        },
    );
    settle(&mut shape, &guide, size, scale);

    // Loose bits go: those that are tiny next to the figure, and all that is not beside a part
    // that stays.
    let seen: Vec<bool> = shape.iter().map(|v| *v > 0.3).collect();
    let parts = Parts::find(&seen, w, h);
    let most = parts.sizes.iter().max().copied().unwrap_or(0);
    let mut kept = vec![false; w * h];
    parts.paint(&mut kept, |part| {
        (100 * parts.sizes[part] >= most).then_some(true)
    });
    let near = widen(&kept, w, h, 2.0 * scale + 0.3);
    for (i, v) in shape.iter_mut().enumerate() {
        if !(kept[i] || near[i] && !seen[i]) {
            *v = 0.0;
        }
    }

    // A gap in the figure goes when it is a speck, or when it is small, closed on all sides and
    // the rough shape has it as figure.
    let figure = shape.iter().filter(|v| **v > 0.5).count();
    let gap: Vec<bool> = shape.iter().map(|v| *v < 0.5).collect();
    let gaps = Parts::find(&gap, w, h);
    let open = opens(&gaps, area, full);
    let means = gaps.means(|i| guide[i]);
    let speck = 40.0 * scale * scale;
    gaps.paint(&mut shape, |part| {
        let size = gaps.sizes[part];
        let fault = !open[part] && 100 * size < figure && means[part] > 0.75;
        ((size as f64) < speck || fault).then_some(1.0)
    });
    shape
}

/// What the model changed far from the edge of the rough shape is put back. Gives what is far
/// outside it.
fn limit(shape: &mut [f32], rough: &[u8], small: Size, full: Size, area: Area) -> Vec<bool> {
    let (w, h) = small;
    let on = |least: f32| -> Vec<bool> {
        rough
            .iter()
            .map(|v| f32::from(*v) >= least * 255.0)
            .collect()
    };
    let as_shape = |mask: Vec<bool>| -> Vec<u8> {
        mask.into_iter()
            .map(|on| if on { 255 } else { 0 })
            .collect()
    };
    let near = larger(&as_shape(widen(&on(0.5), w, h, REACH)), small, full, area);
    let deep = larger(&as_shape(narrow(&on(FIRM), w, h, REACH)), small, full, area);
    for ((v, near), deep) in shape.iter_mut().zip(&near).zip(deep) {
        if deep > 0.5 {
            *v = 1.0;
        } else if *near < 0.5 {
            *v = 0.0;
        }
    }
    near.into_iter().map(|near| near < 0.5).collect()
}

/// Whether pixel `i` of `area` has the color of the picture around pixel `wall` of it.
fn like_the_wall(picture: &[u8], full: Size, area: Area, i: usize, wall: usize) -> bool {
    let wide = area.size().0;
    let at = |i: usize| (area.x0 + i % wide, area.y0 + i / wide);
    let ((x, y), (wx, wy)) = (at(i), at(wall));
    let around = |at: usize, end: usize| at.saturating_sub(2)..(at + 3).min(end);
    let (columns, rows) = (around(wx, full.0), around(wy, full.1));
    let count = (columns.len() * rows.len()) as f32;
    (0..3).all(|color| {
        let value = |x: usize, y: usize| f32::from(picture[(y * full.0 + x) * 4 + color]);
        let sum: f32 = (rows
            .clone()
            .flat_map(|y| columns.clone().map(move |x| (x, y))))
        .map(|(x, y)| value(x, y))
        .sum();
        (value(x, y) - sum / count).abs() < WALL
    })
}

/// Wide half see-through areas become solid or empty, whichever is around them.
fn settle(shape: &mut [f32], guide: &[f32], (w, h): Size, scale: f64) {
    let half: Vec<bool> = shape.iter().map(|v| *v > 0.05 && *v < 0.95).collect();
    let wide = narrow(&half, w, h, 3.0 * scale + 0.3);
    if !wide.contains(&true) {
        return;
    }
    let wide = widen(
        &widen(&wide, w, h, 3.0 * scale + 0.3),
        w,
        h,
        5.0 * scale + 0.3,
    );
    let mut around: Vec<f32> = (shape.iter().zip(guide))
        .map(|(v, guide)| 0.5 * v + 0.5 * f32::from(u8::from(*guide > 0.5)))
        .collect();
    let reach = (10.0 * scale).round() as usize;
    box_blur(&mut around, &mut vec![0.0; w * h], w, h, reach);
    for (i, v) in shape.iter_mut().enumerate() {
        if wide[i] && half[i] {
            *v = f32::from(u8::from(around[i] > 0.7));
        }
    }
}

/// Which gaps may go on outside: those at the picture's top, left or right edge, and at an edge of
/// the area that is not the picture's.
fn opens(gaps: &Parts, area: Area, full: Size) -> Vec<bool> {
    let (w, h) = area.size();
    let mut open = vec![false; gaps.sizes.len()];
    for run in &gaps.runs {
        let y = run.start / w;
        let bottom = y == h - 1 && area.y1 < full.1;
        open[run.part] |= y == 0 || bottom || run.start % w == 0 || run.end % w == 0;
    }
    open
}

/// Gives the soft pixels of the edge the color of the nearest solid ones, as they still hold some
/// of the old background. `shape` lies in `area` of the picture (4 bytes a pixel, `w` wide).
pub(crate) fn recolor(picture: &mut [u8], w: usize, area: Area, shape: &[f32]) {
    let wide = area.size().0;
    let at = |i: usize| ((area.y0 + i / wide) * w + area.x0 + i % wide) * 4;
    let solid = |i: usize| shape[i] > 0.97;
    let soft = |i: usize| shape[i] > 0.0;
    from_nearest(area.size(), solid, soft, |i, from| {
        picture.copy_within(at(from)..at(from) + 3, at(i));
    });
}

/// Goes from the `first` pixels on over the `next` ones that join them, one pixel further each
/// time, and gives `visit` each one with the first pixel it was reached from.
fn from_nearest(
    (w, h): Size,
    first: impl Fn(usize) -> bool,
    next: impl Fn(usize) -> bool,
    mut visit: impl FnMut(usize, usize),
) {
    let beside = |i: usize| {
        let (x, y) = (i % w, i / w);
        [
            (x > 0).then(|| i - 1),
            (x + 1 < w).then_some(i + 1),
            (y > 0).then(|| i - w),
            (y + 1 < h).then_some(i + w),
        ]
    };
    let mut done: Vec<bool> = (0..w * h).map(&first).collect();
    let mut edge: Vec<(usize, usize)> = Vec::new();
    for i in (0..w * h).filter(|i| !first(*i) && next(*i)) {
        if let Some(from) = beside(i).into_iter().flatten().find(|b| first(*b)) {
            edge.push((i, from));
            done[i] = true;
        }
    }
    while !edge.is_empty() {
        let mut further = Vec::new();
        for (i, from) in edge {
            visit(i, from);
            for b in beside(i).into_iter().flatten() {
                if !done[b] && next(b) {
                    done[b] = true;
                    further.push((b, from));
                }
            }
        }
        edge = further;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_model_may_not_open_the_figure_or_add_the_wall() {
        let (small, full @ (w, h)) = ((96, 54), (192, 108));
        let within = |x0: usize, y0: usize, x1: usize, y1: usize| {
            move |i: usize| (x0..x1).contains(&(i % w)) && (y0..y1).contains(&(i / w))
        };
        let (figure, open) = (within(60, 30, 120, 80), within(86, 52, 94, 58));
        // Beside the figure the model adds a bit of the wall, and a lock of hair that was missed.
        let (wall, hair) = (within(120, 30, 128, 50), within(120, 55, 128, 75));
        let rough: Vec<u8> = (0..small.0 * small.1)
            .map(|i| 153 * u8::from(figure(i / small.0 * 2 * w + i % small.0 * 2)))
            .collect();
        let picture: Vec<u8> = (0..w * h)
            .flat_map(|i| match figure(i) || hair(i) {
                true => [30, 60, 90, 255],
                false => [200, 180 + (i % 5) as u8, 160, 255],
            })
            .collect();
        let redrawn = (0..w * h)
            .map(|i| f32::from(u8::from((figure(i) && !open(i)) || wall(i) || hair(i))))
            .collect();
        let shape = cleaned(redrawn, &picture, &rough, small, full, Area::whole(full));
        for (i, v) in shape.into_iter().enumerate() {
            assert_eq!(v, f32::from(u8::from(figure(i) || hair(i))), "pixel {i}");
        }
    }
}
