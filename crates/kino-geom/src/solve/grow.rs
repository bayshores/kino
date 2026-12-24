//! Grows a solution from its start pair: the next key frame is always the one that shows the most
//! known spots, and what is near it is refined before going on. The other frames are placed last.

use super::algebra::{ONE, V3, mul, mul_t, sub, times, turned};
use super::refine::{self, Free};
use super::{
    FEWEST, MOST_KEYS, Solved, THIN, Unsolved, View, WRONG, median, off, pair, placed, widest,
};

type Shown = Vec<Vec<(usize, [f64; 2])>>;

/// Where the tries start, in focal lengths of an ordinary lens.
const STARTS: [f64; 5] = [0.7, 1.0, 1.3, 1.75, 2.5];
/// Key frames that tell which starting focal length is the right one.
const FIRST: usize = 10;
/// A new key frame is refined with this many around it, and held by as many more.
const NEAR: usize = 6;
/// Sightings of one spot that count when cameras are refined.
const LOOKS: usize = 20;
/// Key frames that may be added where the camera swings.
const MORE_KEYS: usize = 40;
/// At most this many frames in a row (a blur) take their camera from the frames around them.
const GAP: usize = 12;

/// A solution on its way.
pub(super) struct Work<'a> {
    pub(super) shown: &'a Shown,
    /// The frames solved together, in rising order.
    pub(super) keys: Vec<usize>,
    pub(super) focal: f64,
    /// The focal length of an ordinary lens, which wins where the pictures do not tell.
    usual: f64,
    views: Vec<Option<View>>,
    pub(super) points: Vec<Option<V3>>,
    /// How much less exact than usual the sightings in each frame are.
    loose: &'a [f64],
}

/// The focal length of an ordinary lens, in picture widths: phones and cameras mostly film with
/// about 0.8 of the longer side.
fn usual(shown: &Shown) -> f64 {
    let most = |k: usize| {
        let all = shown.iter().flatten().map(|(_, at)| at[k].abs());
        all.fold(0.0, f64::max)
    };
    0.8 * (most(1) / most(0).max(1e-9)).max(1.0)
}

/// The way between two turns, as one turn about a line.
fn between(a: &super::M3, b: &super::M3) -> V3 {
    let back: super::M3 = std::array::from_fn(|i| std::array::from_fn(|j| a[j][i]));
    let r = times(b, &back);
    let lean = [r[2][1] - r[1][2], r[0][2] - r[2][0], r[1][0] - r[0][1]];
    let angle = ((r[0][0] + r[1][1] + r[2][2] - 1.0) / 2.0)
        .clamp(-1.0, 1.0)
        .acos();
    let by = if angle < 1e-6 {
        0.5
    } else {
        angle / (2.0 * angle.sin().max(1e-6))
    };
    lean.map(|v| v * by)
}

/// The camera at `share` of the way from `a` to `b`; past 1 it goes on as it went.
fn onward(a: &View, b: &View, share: f64) -> View {
    let turn = times(
        &turned(between(&a.turn, &b.turn).map(|v| v * share)),
        &a.turn,
    );
    let (from, to) = (a.eye(), b.eye());
    let eye: V3 = std::array::from_fn(|i| from[i] + share * (to[i] - from[i]));
    View {
        turn,
        shift: mul(&turn, eye).map(|v| -v),
    }
}

impl<'a> Work<'a> {
    /// Goes on from a solution, with its key frames placed.
    pub(super) fn from(shown: &'a Shown, loose: &'a [f64], keys: &[usize], from: &Solved) -> Self {
        let mut views = vec![None; shown.len()];
        for &key in keys {
            views[key] = Some(from.views[key]);
        }
        Self {
            shown,
            keys: keys.to_vec(),
            focal: from.focal,
            usual: usual(shown),
            views,
            points: from.points.clone(),
            loose,
        }
    }

    fn known(&self, frame: usize) -> Vec<(V3, [f64; 2])> {
        (self.shown[frame].iter())
            .filter_map(|&(i, at)| Some((self.points[i]?, at)))
            .collect()
    }

    /// Cameras to try first for `frame`: those of the placed frames around it.
    fn guesses(&self, frame: usize) -> Vec<View> {
        let mut before = (0..frame).rev().filter_map(|f| Some((f, self.views[f]?)));
        let mut after = (frame + 1..self.views.len()).filter_map(|f| Some((f, self.views[f]?)));
        let (b0, a0) = (before.next(), after.next());
        let (b1, a1) = (before.next(), after.next());
        let on = |x: (usize, View), y: (usize, View)| {
            let share = (frame as f64 - x.0 as f64) / (y.0 as f64 - x.0 as f64);
            onward(&x.1, &y.1, share.min(2.5))
        };
        let mut out = Vec::new();
        match (b0, a0) {
            (Some(b), Some(a)) => out.push(on(b, a)),
            (Some(b), None) => out.extend(b1.map(|x| on(x, b))),
            (None, Some(a)) => out.extend(a1.map(|x| on(x, a))),
            (None, None) => {}
        }
        out.extend(b0.map(|b| b.1));
        out.extend(a0.map(|a| a.1));
        out
    }

    /// Places a frame by the known spots.
    fn place(&mut self, frame: usize) -> bool {
        let known = self.known(frame);
        if known.len() < FEWEST {
            return false;
        }
        let tries = self.guesses(frame).into_iter().map(|near| {
            let view = refine::view(&known, near, self.focal, self.loose[frame]);
            let fits = |(p, at): &&(V3, [f64; 2])| {
                off(&view, *p, *at, self.focal) < WRONG * self.loose[frame]
            };
            (known.iter().filter(fits).count(), view)
        });
        let Some((good, view)) = tries.max_by_key(|t| t.0) else {
            return false;
        };
        if good < FEWEST || good * 5 < known.len() * 2 {
            return false;
        }
        self.views[frame] = Some(view);
        true
    }

    /// Adds the spots that two or more placed key frames see from different sides, and
    /// drops those that no longer fit.
    fn spots(&mut self) {
        let mut looks: Vec<Vec<(View, [f64; 2])>> = vec![Vec::new(); self.points.len()];
        let mut loose = vec![Vec::new(); self.points.len()];
        for &frame in &self.keys {
            if let Some(view) = self.views[frame] {
                for &(i, at) in &self.shown[frame] {
                    looks[i].push((view, at));
                    loose[i].push(self.loose[frame]);
                }
            }
        }
        for ((point, looks), loose) in self.points.iter_mut().zip(&looks).zip(&loose) {
            if looks.is_empty() {
                continue;
            }
            let focal = self.focal;
            let far = |p: V3| {
                let all = (looks.iter().zip(loose)).map(|((v, at), l)| off(v, p, *at, focal) / l);
                median(all.collect())
            };
            let fits = |p: &V3| far(*p) < WRONG && widest(looks, *p) > THIN;
            let again = || (looks.len() > 1).then(|| placed(looks, focal)).flatten();
            *point = point.filter(fits).or_else(|| again().filter(fits));
        }
    }

    /// Refines the cameras of `free` frames with those of `still` ones held.
    fn refine(&mut self, free: &[usize], still: &[usize], rounds: usize, focal: bool) {
        let is = |f: &&usize| self.views[**f].is_some();
        let frames: Vec<usize> = still.iter().chain(free).filter(is).copied().collect();
        let mut held = vec![true; still.iter().filter(is).count()];
        held.resize(frames.len(), false);
        if !held.contains(&true) && !held.is_empty() {
            held[0] = true;
        }
        let mut views: Vec<View> = frames.iter().filter_map(|f| self.views[*f]).collect();
        let mut looks_of = vec![Vec::new(); self.points.len()];
        for (v, &frame) in frames.iter().enumerate() {
            for &(i, at) in &self.shown[frame] {
                if let Some(p) = self.points[i]
                    && off(&views[v], p, at, self.focal) < 3.0 * WRONG * self.loose[frame]
                {
                    looks_of[i].push((v, at));
                }
            }
        }
        let used: Vec<usize> = (0..self.points.len())
            .filter(|i| looks_of[*i].len() > 1)
            .collect();
        // A spot seen in very many frames says no more than one seen in some of them.
        let some = |i: &usize| -> Vec<(usize, [f64; 2])> {
            let all = &looks_of[*i];
            let count = all.len().min(LOOKS);
            (0..count).map(|k| all[k * all.len() / count]).collect()
        };
        let looks: Vec<_> = used.iter().map(some).collect();
        let mut points: Vec<V3> = used.iter().filter_map(|i| self.points[*i]).collect();
        let loose: Vec<f64> = frames.iter().map(|f| self.loose[*f]).collect();
        let free = Free {
            loose: &loose,
            still: &held,
            focal: focal.then_some(self.usual),
        };
        refine::all(
            &mut views,
            &mut points,
            &mut self.focal,
            &looks,
            rounds,
            &free,
        );
        for (view, &frame) in views.iter().zip(&frames) {
            self.views[frame] = Some(*view);
        }
        for (p, &i) in points.iter().zip(&used) {
            self.points[i] = Some(*p);
        }
    }

    fn refine_all(&mut self, rounds: usize, focal: bool) {
        self.refine(&self.keys.clone(), &[], rounds, focal);
    }

    /// Places key frames, the best known first, until `most` are placed or none can be.
    pub(super) fn grow(&mut self, most: usize) {
        let is = |work: &Self, f: usize| work.views[f].is_some();
        let mut count = self.keys.iter().filter(|f| is(self, **f)).count();
        let mut whole = count;
        let mut failed: Vec<usize> = Vec::new();
        while count < most {
            let open = |f: &&usize| !is(self, **f) && !failed.contains(f);
            let next = (self.keys.iter().filter(open))
                .map(|f| (self.known(*f).len(), *f))
                .max();
            let key = match next {
                Some((known, frame)) if known >= FEWEST => {
                    if !self.place(frame) {
                        failed.push(frame);
                        continue;
                    }
                    frame
                }
                _ => match self.smaller_step() {
                    Some(frame) => frame,
                    None => break,
                },
            };
            count += 1;
            failed.clear();
            self.spots();
            let mut near: Vec<usize> = (self.keys.iter().copied())
                .filter(|f| is(self, *f))
                .collect();
            let at = near.partition_point(|f| *f < key);
            let mut order: Vec<usize> = (0..near.len()).collect();
            order.sort_by_key(|i| i.abs_diff(at));
            near = order.iter().map(|i| near[*i]).collect();
            if count * 4 > whole * 5 {
                whole = count;
                self.refine(&near, &[], 8, count > 4);
            } else {
                let (free, rest) = near.split_at(near.len().min(NEAR));
                self.refine(free, &rest[..rest.len().min(NEAR)], 5, false);
            }
            self.spots();
        }
    }

    /// When no key frame can be placed, the way there is too long (a sudden swing): one of the
    /// frames before it becomes a key frame too, as far on as can be placed.
    fn smaller_step(&mut self) -> Option<usize> {
        if self.keys.len() >= MOST_KEYS + MORE_KEYS {
            return None;
        }
        let ends: Vec<(usize, usize)> = (self.keys.windows(2))
            .filter_map(|k| match (self.views[k[0]], self.views[k[1]]) {
                (Some(_), None) => Some((k[0], k[1])),
                (None, Some(_)) => Some((k[1], k[0])),
                _ => None,
            })
            .collect();
        for (from, to) in ends {
            let mut step = from.abs_diff(to) / 2;
            while step > 0 {
                let frame = if to > from { from + step } else { from - step };
                if self.place(frame) {
                    let at = self.keys.partition_point(|f| *f < frame);
                    self.keys.insert(at, frame);
                    return Some(frame);
                }
                step /= 2;
            }
        }
        None
    }

    /// All key frames together.
    pub(super) fn finish(&mut self) {
        for _ in 0..4 {
            self.refine_all(15, true);
            self.spots();
        }
        self.grow(usize::MAX);
        self.refine_all(15, true);
        self.spots();
    }

    /// The camera of every frame: placed by its spots, or between its neighbours in a short blur.
    pub(super) fn every_frame(&mut self) -> Option<Vec<View>> {
        for frame in 0..self.views.len() {
            if self.views[frame].is_none() {
                self.place(frame);
            }
        }
        let mut gap = 0;
        let views = (0..self.views.len()).map(|frame| {
            gap = if self.views[frame].is_some() {
                0
            } else {
                gap + 1
            };
            if gap > GAP {
                return None;
            }
            self.views[frame].or_else(|| self.guesses(frame).first().copied())
        });
        views.collect()
    }

    /// How badly the cameras explain what was seen, from 0 to 1. Every spot gets the place that
    /// suits these cameras best, near or endlessly far, so that a wrong camera cannot look good
    /// by leaving out what does not suit it. A key frame without a camera counts whole.
    fn misfit(&self) -> f64 {
        let mut looks: Vec<Vec<(View, [f64; 2], f64)>> = vec![Vec::new(); self.points.len()];
        let (mut sum, mut count) = (0.0, 0usize);
        for &frame in &self.keys {
            for &(i, at) in &self.shown[frame] {
                match self.views[frame] {
                    Some(view) => looks[i].push((view, at, WRONG * self.loose[frame])),
                    None => (sum, count) = (sum + 1.0, count + 1),
                }
            }
        }
        for (looks, known) in looks.iter().zip(&self.points) {
            let [(view, at, _), _, _, ..] = looks[..] else {
                continue;
            };
            let cost = |p: V3| -> f64 {
                let one = |(v, at, wrong): &(View, [f64; 2], f64)| {
                    (off(v, p, *at, self.focal) / wrong).min(1.0)
                };
                looks.iter().map(one).sum()
            };
            let ray = [at[0] / self.focal, at[1] / self.focal, 1.0].map(|v| v * 1e7);
            let far = mul_t(&view.turn, sub(ray, view.shift));
            let two: Vec<(View, [f64; 2])> = looks.iter().map(|l| (l.0, l.1)).collect();
            let near = known.or_else(|| placed(&two, self.focal));
            sum += near.map_or(f64::INFINITY, cost).min(cost(far));
            count += looks.len();
        }
        sum / count.max(1) as f64 + refine::PULL * refine::odd(self.focal, self.usual).powi(2)
    }

    pub(super) fn error(&self) -> f64 {
        let mut all = Vec::new();
        for (frame, view) in self.views.iter().enumerate() {
            let Some(view) = view else { continue };
            let known = self.known(frame);
            let far = |(p, at): &(V3, [f64; 2])| off(view, *p, *at, self.focal) / self.loose[frame];
            all.extend(known.iter().map(far));
        }
        median(all)
    }
}

/// One try from one focal length: the start pair, then everything that can be added to it.
fn from_focal<'a>(
    shown: &'a Shown,
    loose: &'a [f64],
    keys: &[usize],
    spots: usize,
    focal: f64,
) -> Result<Work<'a>, Unsolved> {
    let (a, b, view) = pair::best(shown, keys, focal)?;
    let mut work = Work {
        shown,
        keys: keys.to_vec(),
        focal,
        usual: usual(shown),
        views: vec![None; shown.len()],
        points: vec![None; spots],
        loose,
    };
    work.views[keys[a]] = Some(View {
        turn: ONE,
        shift: [0.0; 3],
    });
    work.views[keys[b]] = Some(view);
    work.spots();
    work.refine_all(10, false);
    work.grow(FIRST);
    work.refine_all(15, true);
    work.spots();
    work.grow(usize::MAX);
    work.finish();
    Ok(work)
}

/// The try whose cameras explain most of what was seen. Each focal length has its own thread.
pub(super) fn best<'a>(
    shown: &'a Shown,
    loose: &'a [f64],
    keys: &[usize],
    spots: usize,
) -> Result<Work<'a>, Unsolved> {
    let tries: Vec<_> = std::thread::scope(|scope| {
        let one = |focal| scope.spawn(move || from_focal(shown, loose, keys, spots, focal));
        let running = STARTS.map(|by| by * usual(shown)).map(one);
        (running.into_iter())
            .filter_map(|t| t.join().ok())
            .collect()
    });
    let why = tries.iter().find_map(|t| t.as_ref().err().copied());
    (tries.into_iter().flatten())
        .map(|work| (work.misfit(), work))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, work)| work)
        .ok_or(why.unwrap_or(Unsolved::NoAgreement))
}
