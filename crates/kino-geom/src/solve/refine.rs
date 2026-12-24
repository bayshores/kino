//! Makes cameras, points and focal length agree with every sighting as well as they can.

use super::algebra::{M3, ONE, V3, add, inverse, mul, solve_even, times, turned};
use super::{SOFT, View};

/// What `slopes` finds: by the camera, by the point, what is left, and its weight.
type Slopes = ([[f64; 6]; 2], [[f64; 3]; 2], [f64; 2], f64);

/// How the picture place of a point changes with the camera's turn and shift (6) and with the
/// point as the camera sees it (3); then what is left, and its weight.
fn slopes(view: &View, p: V3, at: [f64; 2], focal: f64, soft: f64) -> Option<Slopes> {
    let r = mul(&view.turn, p);
    let c = add(r, view.shift);
    if c[2] < 1e-6 {
        return None;
    }
    let (x, y, z) = (c[0], c[1], 1.0 / c[2]);
    let left = [focal * x * z - at[0], focal * y * z - at[1]];
    let seen = [
        [focal * z, 0.0, -focal * x * z * z],
        [0.0, focal * z, -focal * y * z * z],
    ];
    let camera = seen.map(|s| {
        [
            s[2] * r[1] - s[1] * r[2],
            s[0] * r[2] - s[2] * r[0],
            s[1] * r[0] - s[0] * r[1],
            s[0],
            s[1],
            s[2],
        ]
    });
    let far = left[0].hypot(left[1]);
    Some((camera, seen, left, 1.0 / (1.0 + (far / soft).powi(2))))
}

fn cost_of(view: &View, p: V3, at: [f64; 2], focal: f64, soft: f64) -> f64 {
    // Behind the camera costs as much as a sighting a whole picture away.
    let far = view
        .shows(p, focal)
        .map_or(1.0, |s| (s[0] - at[0]).hypot(s[1] - at[1]));
    (far / soft).powi(2).ln_1p()
}

fn nudged(view: &View, step: &[f64]) -> View {
    let turn = times(&turned([step[0], step[1], step[2]]), &view.turn);
    View {
        turn,
        shift: add(view.shift, [step[3], step[4], step[5]]),
    }
}

/// One camera from points already known.
/// `loose` is how much less exact than usual its sightings are.
pub(super) fn view(known: &[(V3, [f64; 2])], near: View, focal: f64, loose: f64) -> View {
    // Loosely first, so that a start some way off still finds its place.
    [40.0, 8.0, 1.0].iter().fold(near, |view, soft| {
        settle(known, view, focal, 6, soft * loose * SOFT)
    })
}

/// The turn alone, of a camera that stays where it is.
pub(super) fn turn(known: &[(V3, [f64; 2])], focal: f64) -> M3 {
    settle(
        known,
        View {
            turn: ONE,
            shift: [0.0; 3],
        },
        focal,
        3,
        SOFT,
    )
    .turn
}

/// Lets the first `free` of a camera's six numbers (its turn, then its shift) move.
fn settle(known: &[(V3, [f64; 2])], mut view: View, focal: f64, free: usize, soft: f64) -> View {
    let total = |v: &View| {
        known
            .iter()
            .map(|(p, at)| cost_of(v, *p, *at, focal, soft))
            .sum::<f64>()
    };
    let (mut now, mut damp) = (total(&view), 1e-4);
    for _ in 0..40 {
        let (mut a, mut b) = (vec![0.0; 36], vec![0.0; 6]);
        for (p, at) in known {
            let Some((camera, _, left, weight)) = slopes(&view, *p, *at, focal, soft) else {
                continue;
            };
            for k in 0..2 {
                for i in 0..6 {
                    b[i] -= weight * camera[k][i] * left[k];
                    for j in 0..6 {
                        a[i * 6 + j] += weight * camera[k][i] * camera[k][j];
                    }
                }
            }
        }
        for i in 0..6 {
            a[i * 7] += damp * a[i * 7] + 1e-12;
        }
        for i in free..6 {
            for j in 0..6 {
                (a[i * 6 + j], a[j * 6 + i]) = (0.0, 0.0);
            }
            (a[i * 7], b[i]) = (1.0, 0.0);
        }
        let Some(step) = solve_even(a, b) else { break };
        let next = nudged(&view, &step);
        let then = total(&next);
        if then < now {
            let done = now - then < 1e-8 * now;
            (view, now, damp) = (next, then, (damp * 0.2).max(1e-9));
            if done {
                break;
            }
        } else {
            damp *= 8.0;
            if damp > 1e8 {
                break;
            }
        }
    }
    view
}

/// What one point adds: its own part, and how it hangs on each camera (6) and on the focal length.
struct Part {
    inv: M3,
    b: V3,
    /// `(place in the big system, how that unknown pulls the point)`.
    ties: Vec<(usize, V3)>,
}

/// How hard the focal length is pulled to the usual one, a sighting. It decides only where the
/// pictures fit many lenses alike.
pub(super) const PULL: f64 = 0.01;

/// How unusual a focal length is: 1 for a lens a third longer or shorter.
pub(super) fn odd(focal: f64, usual: f64) -> f64 {
    (focal / usual).ln() / 0.3
}

/// What `all` may move besides the points.
pub(super) struct Free<'a> {
    /// Cameras that stay as they are.
    pub still: &'a [bool],
    /// How much less exact than usual the sightings of each camera are.
    pub loose: &'a [f64],
    /// The focal length may move: it is pulled a little to this one.
    pub focal: Option<f64>,
}

/// The sums of one round: the big system and what each point adds to it.
struct Sums {
    a: Vec<f64>,
    b: Vec<f64>,
    parts: Vec<Part>,
}

type Looks = [Vec<(usize, [f64; 2])>];

fn sums(
    views: &[View],
    points: &[V3],
    focal: f64,
    looks: &Looks,
    (damp, loose): (f64, &[f64]),
) -> Sums {
    let base = views.len() * 6;
    let n = base + 1;
    let (mut a, mut b) = (vec![0.0; n * n], vec![0.0; n]);
    let mut parts = Vec::with_capacity(points.len());
    for (looks, p) in looks.iter().zip(points) {
        let (mut own, mut pull) = ([[0.0; 3]; 3], [0.0; 3]);
        let mut ties: Vec<(usize, V3)> = Vec::with_capacity(looks.len() * 6 + 1);
        let mut lens = [0.0; 3];
        for (v, at) in looks {
            let view = &views[*v];
            let Some((camera, seen, left, weight)) = slopes(view, *p, *at, focal, loose[*v] * SOFT)
            else {
                continue;
            };
            let weight = weight / (loose[*v] * loose[*v]);
            let start = ties.len();
            ties.extend((0..6).map(|i| (v * 6 + i, [0.0; 3])));
            for k in 0..2 {
                let world = super::mul_t(&view.turn, seen[k]);
                let zoom = (left[k] + at[k]) / focal;
                for i in 0..3 {
                    pull[i] -= weight * world[i] * left[k];
                    for j in 0..3 {
                        own[i][j] += weight * world[i] * world[j];
                    }
                }
                for i in 0..6 {
                    let row = v * 6 + i;
                    b[row] -= weight * camera[k][i] * left[k];
                    for j in 0..6 {
                        a[row * n + v * 6 + j] += weight * camera[k][i] * camera[k][j];
                    }
                    a[base * n + row] += weight * camera[k][i] * zoom;
                    for j in 0..3 {
                        ties[start + i].1[j] += weight * camera[k][i] * world[j];
                    }
                }
                b[base] -= weight * zoom * left[k];
                a[base * n + base] += weight * zoom * zoom;
                for j in 0..3 {
                    lens[j] += weight * zoom * world[j];
                }
            }
        }
        ties.push((base, lens));
        for (i, row) in own.iter_mut().enumerate() {
            row[i] += damp * row[i] + 1e-12;
        }
        let inv = inverse(&own).unwrap_or([[0.0; 3]; 3]);
        parts.push(Part { inv, b: pull, ties });
    }
    for i in 0..n {
        a[i * n + i] += damp * a[i * n + i] + 1e-12;
    }
    for part in &parts {
        let eased: Vec<V3> = part.ties.iter().map(|(_, t)| mul(&part.inv, *t)).collect();
        for ((row, _), e) in part.ties.iter().zip(&eased) {
            b[*row] -= super::dot(*e, part.b);
            for (column, t) in &part.ties {
                if column <= row {
                    a[row * n + column] -= super::dot(*e, *t);
                }
            }
        }
    }
    Sums { a, b, parts }
}

/// Cameras, points and focal length together, as far as `free` lets them.
/// Each point is worked out of the equations first, so only the cameras are solved at once.
pub(super) fn all(
    views: &mut Vec<View>,
    points: &mut Vec<V3>,
    focal: &mut f64,
    looks: &Looks,
    rounds: usize,
    free: &Free,
) {
    let base = views.len() * 6;
    let n = base + 1;
    let pull = PULL * looks.iter().map(Vec::len).sum::<usize>() as f64;
    let total = |views: &[View], points: &[V3], focal: f64| -> f64 {
        let one = |p: &V3, (v, at): &(usize, [f64; 2])| {
            let soft = free.loose[*v] * SOFT;
            cost_of(&views[*v], *p, *at, focal, soft)
        };
        (looks.iter().zip(points))
            .flat_map(|(l, p)| l.iter().map(move |look| one(p, look)))
            .sum::<f64>()
            + pull * free.focal.map_or(0.0, |usual| odd(focal, usual).powi(2))
    };
    let held = |i: usize| match i.checked_sub(base) {
        None => free.still[i / 6],
        Some(_) => free.focal.is_none(),
    };
    let (mut now, mut damp) = (total(views, points, *focal), 1e-4);
    for _ in 0..rounds {
        let Sums {
            mut a,
            mut b,
            parts,
        } = sums(views, points, *focal, looks, (damp, free.loose));
        if let Some(usual) = free.focal {
            // In the units of the sums, where a sighting `SOFT` off weighs `SOFT` squared.
            let weight = pull * SOFT * SOFT / (0.3 * *focal);
            b[base] -= weight * odd(*focal, usual);
            a[base * n + base] += weight / (0.3 * *focal);
        }
        for i in (0..n).filter(|i| held(*i)) {
            for j in 0..n {
                a[i * n + j] = 0.0;
                a[j * n + i] = 0.0;
            }
            (a[i * n + i], b[i]) = (1.0, 0.0);
        }
        let Some(step) = solve_even(a, b) else {
            damp *= 8.0;
            continue;
        };
        let next: Vec<View> = (views.iter().zip(step.chunks(6)))
            .map(|(v, s)| nudged(v, s))
            .collect();
        let lens = (*focal + step[base]).clamp(0.35, 6.0);
        let moved: Vec<V3> = (points.iter().zip(&parts))
            .map(|(p, part)| {
                let mut left = part.b;
                for (column, tie) in &part.ties {
                    for i in 0..3 {
                        left[i] -= tie[i] * step[*column];
                    }
                }
                add(*p, mul(&part.inv, left))
            })
            .collect();
        let then = total(&next, &moved, lens);
        if then < now {
            let done = now - then < 1e-6 * now;
            (*views, *points, *focal) = (next, moved, lens);
            (now, damp) = (then, (damp * 0.2).max(1e-9));
            if done {
                break;
            }
        } else {
            damp *= 8.0;
        }
    }
}
