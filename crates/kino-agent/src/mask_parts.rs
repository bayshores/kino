//! Masks of a picture: what is near one, and the joined parts it is made of.

/// Every pixel at most `reach` pixels from one that is on.
pub(crate) fn widen(mask: &[bool], w: usize, h: usize, reach: f64) -> Vec<bool> {
    // How far the nearest pixel that is on is in its own row.
    let mut gaps = vec![u8::MAX; w * h];
    let mut any = vec![false; h];
    for (y, row) in mask.chunks_exact(w).enumerate() {
        any[y] = row.contains(&true);
        if !any[y] {
            continue;
        }
        let gaps = &mut gaps[y * w..(y + 1) * w];
        let mut gap = u8::MAX;
        for (on, out) in row.iter().zip(gaps.iter_mut()) {
            gap = if *on { 0 } else { gap.saturating_add(1) };
            *out = gap;
        }
        gap = u8::MAX;
        for (on, out) in row.iter().zip(gaps.iter_mut()).rev() {
            gap = if *on { 0 } else { gap.saturating_add(1) };
            *out = gap.min(*out);
        }
    }
    let rows = reach as usize;
    let mut out = vec![false; w * h];
    for (y, out) in out.chunks_exact_mut(w).enumerate() {
        for from in y.saturating_sub(rows)..(y + rows + 1).min(h) {
            if !any[from] {
                continue;
            }
            let down = from.abs_diff(y) as f64;
            let across = (reach * reach - down * down).sqrt() as u8;
            for (out, gap) in out.iter_mut().zip(&gaps[from * w..(from + 1) * w]) {
                *out |= *gap <= across;
            }
        }
    }
    out
}

/// Every pixel with none that is off within `reach` pixels (what is outside the picture is on).
pub(crate) fn narrow(mask: &[bool], w: usize, h: usize, reach: f64) -> Vec<bool> {
    let off: Vec<bool> = mask.iter().map(|on| !on).collect();
    let mut near = widen(&off, w, h, reach);
    near.iter_mut().for_each(|on| *on = !*on);
    near
}

/// Pixels of one part that lie side by side: `start..end` in the mask.
pub(crate) struct Run {
    pub start: usize,
    pub end: usize,
    pub part: usize,
}

/// The joined parts of a mask: pixels beside, above and below each other. Masks of several frames
/// may lie one after another; a pixel is then also joined with the same one a frame earlier.
pub(crate) struct Parts {
    pub runs: Vec<Run>,
    /// How many pixels each part has.
    pub sizes: Vec<usize>,
}

impl Parts {
    pub fn find(mask: &[bool], w: usize, h: usize) -> Self {
        let mut runs: Vec<Run> = Vec::new();
        // Where each row's runs begin, and which part each part turned out to be the same as.
        let mut rows = vec![0];
        let mut same: Vec<usize> = Vec::new();
        for (y, row) in mask.chunks_exact(w).enumerate() {
            let mut x = 0;
            while let Some(from) = row[x..].iter().position(|on| *on).map(|gap| x + gap) {
                x = (row[from..].iter().position(|on| !on)).map_or(w, |long| from + long);
                let part = same.len();
                same.push(part);
                runs.push(Run {
                    start: y * w + from,
                    end: y * w + x,
                    part,
                });
            }
            rows.push(runs.len());
            let (above, before) = (y % h != 0, y >= h);
            for back in [above.then_some(1), before.then_some(h)] {
                let Some(back) = back else { continue };
                let (mut old, mut new) = (rows[y - back], rows[y]);
                while old < rows[y - back + 1] && new < rows[y + 1] {
                    let (start, end) = (runs[old].start + back * w, runs[old].end + back * w);
                    if start < runs[new].end && runs[new].start < end {
                        join(&mut same, runs[old].part, runs[new].part);
                    }
                    if end <= runs[new].end {
                        old += 1;
                    } else {
                        new += 1;
                    }
                }
            }
        }
        let mut names = vec![0; same.len()];
        let mut sizes = Vec::new();
        for part in 0..same.len() {
            let first = first(&mut same, part);
            if first == part {
                names[part] = sizes.len();
                sizes.push(0);
            }
            names[part] = names[first];
        }
        for run in &mut runs {
            run.part = names[run.part];
            sizes[run.part] += run.end - run.start;
        }
        Self { runs, sizes }
    }

    /// The mean over each part of what `value` says of a pixel.
    pub fn means(&self, value: impl Fn(usize) -> f32) -> Vec<f32> {
        let mut sums = vec![0f64; self.sizes.len()];
        for run in &self.runs {
            sums[run.part] += (run.start..run.end)
                .map(|i| f64::from(value(i)))
                .sum::<f64>();
        }
        (sums.iter().zip(&self.sizes))
            .map(|(sum, size)| (sum / *size as f64) as f32)
            .collect()
    }

    /// Writes `value` over the parts that `which` picks.
    pub fn paint<T: Copy>(&self, onto: &mut [T], which: impl Fn(usize) -> Option<T>) {
        for run in &self.runs {
            if let Some(value) = which(run.part) {
                onto[run.start..run.end].fill(value);
            }
        }
    }
}

fn first(same: &mut [usize], mut part: usize) -> usize {
    while same[part] != part {
        same[part] = same[same[part]];
        part = same[part];
    }
    part
}

fn join(same: &mut [usize], one: usize, other: usize) {
    let (one, other) = (first(same, one), first(same, other));
    same[one.max(other)] = one.min(other);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_grow_shrink_and_split_into_their_parts() {
        let (w, h) = (24, 16);
        // A 9x9 square, and a U whose arms only meet at the bottom.
        let on = |x: usize, y: usize| {
            let square = (1..10).contains(&x) && (1..10).contains(&y);
            let arms = (x == 14 || x == 20) && (2..12).contains(&y);
            square || arms || (y == 12 && (14..21).contains(&x))
        };
        let mask: Vec<bool> = (0..w * h).map(|i| on(i % w, i / w)).collect();
        let parts = Parts::find(&mask, w, h);
        assert_eq!(parts.sizes, [81, 27]);
        assert_eq!(parts.means(|i| (i / w) as f32)[0], 5.0);

        // The next frame's bar covers a pixel of each: all three are one part.
        let mut two = mask.clone();
        two.extend((0..w * h).map(|i| i / w == 9 && (9..15).contains(&(i % w))));
        assert_eq!(Parts::find(&two, w, h).sizes, [81 + 27 + 6]);

        // Two pixels away in a line, but not two across and two down.
        let wide = widen(&mask, w, h, 2.3);
        assert!(wide[11 * w + 5] && !wide[11 * w + 11] && !wide[12 * w + 5]);
        // The thin U goes, the square stays as it was except for its corners.
        let opened = widen(&narrow(&mask, w, h, 2.3), w, h, 2.3);
        assert!(!opened[5 * w + 14] && opened[5 * w + 1] && !opened[w + 1]);
    }
}
