//! Finds how a real camera moved from spots followed through its pictures: where it stood, how it
//! was turned, how wide it sees, and where the spots are in 3D.
//!
//! Two pictures far enough apart start it. Every other picture is then placed by the spots already
//! known, new spots are added, and all of it is refined together (`refine`). Pictures are measured
//! in widths from their middle, so nothing here depends on the size of the video. x goes right,
//! y down, z away from the viewer. The size of the world cannot be known from pictures alone.

mod algebra;
mod grow;
mod pair;
mod refine;

pub use algebra::M3;
use algebra::{V3, add, dot, len, mul, mul_t, solve_small, sub};

/// One spot of the scene: the frames that show it, and where (in picture widths from the middle).
#[derive(Debug, Clone, Default)]
pub struct Spot {
    pub seen: Vec<(usize, [f64; 2])>,
}

/// A camera in one frame. A point `p` of the world is at `turn * p + shift` for the camera.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub turn: M3,
    pub shift: V3,
}

impl View {
    pub fn sees(&self, p: V3) -> V3 {
        add(mul(&self.turn, p), self.shift)
    }

    /// Where the camera stands.
    pub fn eye(&self) -> V3 {
        mul_t(&self.turn, self.shift).map(|v| -v)
    }

    /// Where `p` shows in the picture, or `None` behind the camera.
    pub fn shows(&self, p: V3, focal: f64) -> Option<[f64; 2]> {
        let c = self.sees(p);
        (c[2] > 1e-6).then(|| [focal * c[0] / c[2], focal * c[1] / c[2]])
    }
}

#[derive(Debug, Clone)]
pub struct Solved {
    /// Focal length in picture widths.
    pub focal: f64,
    /// One for each frame.
    pub views: Vec<View>,
    /// One for each spot that could be placed.
    pub points: Vec<Option<V3>>,
    /// The usual distance between a spot and where the solved camera shows it, in picture widths.
    pub error: f64,
    /// The usual angle, in degrees, between the two widest looks at a spot.
    pub parallax: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unsolved {
    /// Too few spots, or none lives long enough.
    FewSpots,
    /// The camera turned but did not travel, so near and far move alike.
    OnlyTurns,
    /// The spots do not agree on one camera.
    NoAgreement,
}

/// A spot this far from its place (in picture widths) counts less and less.
const SOFT: f64 = 0.0008;
/// A sighting farther off than this is a mistake.
const WRONG: f64 = 0.0030;
/// How far spots must move, in picture widths, before a frame is worth solving with the others.
const STEP: f64 = 0.02;
/// Sightings are half as exact in a picture that moves this far, in picture widths, in a frame.
const FAST: f64 = 0.010;
const MOST_KEYS: usize = 90;
const FEW_KEYS: usize = 16;
const FEWEST: usize = 16;
/// Two looks at a spot closer than this many degrees say nothing sure about its distance.
const THIN: f64 = 0.8;

/// The point nearest to all the lines of sight.
fn placed(looks: &[(View, [f64; 2])], focal: f64) -> Option<V3> {
    let (mut a, mut b) = ([[0.0; 3]; 3], [0.0; 3]);
    for (view, at) in looks {
        let ray = mul_t(&view.turn, [at[0] / focal, at[1] / focal, 1.0]);
        let ray = ray.map(|v| v / len(ray));
        let eye = view.eye();
        for i in 0..3 {
            for j in 0..3 {
                let part = f64::from(u8::from(i == j)) - ray[i] * ray[j];
                a[i][j] += part;
                b[i] += part * eye[j];
            }
        }
    }
    let p = solve_small(a, b)?;
    looks.iter().all(|(v, _)| v.sees(p)[2] > 1e-6).then_some(p)
}

/// The widest angle, in degrees, between lines of sight to `p`.
fn widest(looks: &[(View, [f64; 2])], p: V3) -> f64 {
    let ways: Vec<V3> = (looks.iter())
        .map(|(v, _)| {
            let way = sub(p, v.eye());
            way.map(|x| x / len(way).max(1e-12))
        })
        .collect();
    // The way farthest from the first, then the one farthest from that.
    let farthest = |from: V3| -> (f64, V3) {
        let all = ways.iter().map(|way| (dot(from, *way), *way));
        all.min_by(|a, b| a.0.total_cmp(&b.0))
            .unwrap_or((1.0, from))
    };
    let Some(first) = ways.first() else {
        return 0.0;
    };
    let (least, _) = farthest(farthest(*first).1);
    least.clamp(-1.0, 1.0).acos().to_degrees()
}

fn median(mut values: Vec<f64>) -> f64 {
    if values.is_empty() {
        return f64::INFINITY;
    }
    let mid = values.len() / 2;
    *values.select_nth_unstable_by(mid, f64::total_cmp).1
}

/// What each frame shows: `(spot, place)`.
fn by_frame(spots: &[Spot], frames: usize) -> Vec<Vec<(usize, [f64; 2])>> {
    let mut all = vec![Vec::new(); frames];
    for (i, spot) in spots.iter().enumerate() {
        for &(frame, at) in &spot.seen {
            if frame < frames {
                all[frame].push((i, at));
            }
        }
    }
    all
}

fn shared(a: &[(usize, [f64; 2])], b: &[(usize, [f64; 2])]) -> Vec<(usize, [f64; 2], [f64; 2])> {
    let (mut i, mut j, mut out) = (0, 0, Vec::new());
    while i < a.len() && j < b.len() {
        match a[i].0.cmp(&b[j].0) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                out.push((a[i].0, a[i].1, b[j].1));
                (i, j) = (i + 1, j + 1);
            }
        }
    }
    out
}

/// How much less exact than usual the sightings of each frame are: a fast move blurs the picture,
/// and leans it, as most cameras read it line by line.
fn loose(shown: &[Vec<(usize, [f64; 2])>]) -> Vec<f64> {
    let speed = |a: &[(usize, [f64; 2])], b: &[(usize, [f64; 2])]| {
        let far = |s: &(usize, [f64; 2], [f64; 2])| (s.1[0] - s.2[0]).hypot(s.1[1] - s.2[1]);
        let all: Vec<f64> = shared(a, b).iter().map(far).collect();
        if all.is_empty() { 0.0 } else { median(all) }
    };
    let steps: Vec<f64> = shown.windows(2).map(|w| speed(&w[0], &w[1])).collect();
    (0..shown.len())
        .map(|f| {
            let around = steps[f.saturating_sub(1)..(f + 1).min(steps.len())].iter();
            1.0 + (around.fold(0.0f64, |a, b| a.max(*b)) / FAST).min(9.0)
        })
        .collect()
}

/// The frames solved together: a new one each time the picture has moved on by `step`.
fn keys_by(shown: &[Vec<(usize, [f64; 2])>], step: f64) -> Vec<usize> {
    let (mut out, mut last) = (vec![0], 0);
    for (frame, now) in shown.iter().enumerate().skip(1) {
        let both = shared(&shown[last], now);
        let far = |s: &(usize, [f64; 2], [f64; 2])| (s.1[0] - s.2[0]).hypot(s.1[1] - s.2[1]);
        let moved = median(both.iter().map(far).collect());
        if moved > step || both.len() * 5 < shown[last].len() * 3 {
            out.push(frame);
            last = frame;
        }
    }
    if last + 1 != shown.len() {
        out.push(shown.len() - 1);
    }
    out
}

/// Not too many key frames, for speed, and enough of them in a clip that hardly moves.
fn keys(shown: &[Vec<(usize, [f64; 2])>]) -> Vec<usize> {
    let mut step = STEP;
    let mut out = keys_by(shown, step);
    while out.len() > MOST_KEYS && step < 1.0 {
        step *= 1.3;
        out = keys_by(shown, step);
    }
    // Spots that leave fast keep making keys whatever the step: take some of them, evenly.
    if out.len() > MOST_KEYS {
        let last = out.len() - 1;
        out = (0..MOST_KEYS)
            .map(|i| out[i * last / (MOST_KEYS - 1)])
            .collect();
    }
    while out.len() < FEW_KEYS && step > STEP / 8.0 {
        step /= 1.5;
        out = keys_by(shown, step);
    }
    out
}

fn off(view: &View, p: V3, at: [f64; 2], focal: f64) -> f64 {
    view.shows(p, focal)
        .map_or(f64::INFINITY, |s| (s[0] - at[0]).hypot(s[1] - at[1]))
}

/// Finds the camera of every frame. `spots` must list their frames in rising order.
pub fn solve(spots: &[Spot], frames: usize) -> Result<Solved, Unsolved> {
    let shown = by_frame(spots, frames);
    if frames < 3 || shown.iter().filter(|f| f.len() < FEWEST).count() > frames / 10 {
        return Err(Unsolved::FewSpots);
    }
    let keys = keys(&shown);
    if !pair::travels(&shown, &keys) {
        return Err(Unsolved::OnlyTurns);
    }
    let loose = loose(&shown);
    let work = grow::best(&shown, &loose, &keys, spots.len())?;
    done(work)
}

/// Solves again from what `solve` found, when its spots were seen in more frames since: a place
/// that is seen again late in the clip takes out what the camera drifted in between.
pub fn improve(spots: &[Spot], from: &Solved) -> Result<Solved, Unsolved> {
    let shown = by_frame(spots, from.views.len());
    let (keys, loose) = (keys(&shown), loose(&shown));
    let mut work = grow::Work::from(&shown, &loose, &keys, from);
    work.finish();
    done(work)
}

/// The frames that a second look for spots should go through.
pub fn key_frames(spots: &[Spot], frames: usize) -> Vec<usize> {
    keys(&by_frame(spots, frames))
}

fn done(mut work: grow::Work) -> Result<Solved, Unsolved> {
    let views = work.every_frame().ok_or(Unsolved::NoAgreement)?;
    let error = work.error();
    if error > WRONG / 2.0 {
        return Err(Unsolved::NoAgreement);
    }
    let mut looks: Vec<Vec<(View, [f64; 2])>> = vec![Vec::new(); work.points.len()];
    for &frame in &work.keys {
        for &(i, at) in &work.shown[frame] {
            looks[i].push((views[frame], at));
        }
    }
    let angles = (work.points.iter().zip(&looks)).filter_map(|(p, l)| Some(widest(l, (*p)?)));
    let parallax = median(angles.collect());
    Ok(Solved {
        focal: work.focal,
        views,
        points: work.points,
        error,
        parallax,
    })
}

#[cfg(test)]
mod tests;
