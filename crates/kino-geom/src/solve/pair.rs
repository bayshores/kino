//! The start: two key frames that see the same spots from clearly different places.

use super::algebra::{ONE, V3, cross, dot, len, mul, solve_even, times, turned};
use super::{SOFT, THIN, Unsolved, View, WRONG, median, placed, refine, shared, widest};

type Both = (usize, [f64; 2], [f64; 2]);

/// Near and far things must part by this much, in picture widths, to tell how far they are.
const PARTS: f64 = 0.0012;

/// How far the two sightings of a spot are from one line of sight, in picture widths.
fn apart(turn: &super::M3, way: V3, both: &Both, focal: f64) -> f64 {
    let a = [both.1[0] / focal, both.1[1] / focal, 1.0];
    let b = [both.2[0] / focal, both.2[1] / focal, 1.0];
    let line = cross(way, mul(turn, a));
    let back = super::mul_t(turn, cross(way, b));
    let flat = line[0].powi(2) + line[1].powi(2) + back[0].powi(2) + back[1].powi(2);
    focal * dot(b, line) / flat.sqrt().max(1e-12)
}

/// Two directions square to `way`: how it may lean.
fn sides(way: V3) -> [V3; 2] {
    let other = if way[2].abs() < 0.8 {
        [0.0, 0.0, 1.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let a = cross(way, other);
    let a = a.map(|v| v / len(a));
    [a, cross(way, a)]
}

fn cost(turn: &super::M3, way: V3, both: &[Both], focal: f64) -> f64 {
    both.iter()
        .map(|b| (1.0 + (apart(turn, way, b, focal) / SOFT).powi(2)).ln())
        .sum()
}

/// Turns and moves the second camera until the sightings agree, from one first guess of its way.
fn settle(both: &[Both], mut way: V3, focal: f64) -> (super::M3, V3, f64) {
    let (mut turn, mut damp) = (ONE, 1e-3);
    let mut now = cost(&turn, way, both, focal);
    for _ in 0..40 {
        let lean = sides(way);
        let moved = |k: usize, by: f64| {
            let mut w = [0.0; 3];
            if k < 3 {
                w[k] = by;
                (times(&turned(w), &turn), way)
            } else {
                let next: V3 = std::array::from_fn(|i| way[i] + by * lean[k - 3][i]);
                (turn, next.map(|v| v / len(next)))
            }
        };
        let tries: [_; 5] = std::array::from_fn(|k| moved(k, 1e-6));
        let (mut a, mut b) = (vec![0.0; 25], vec![0.0; 5]);
        for one in both {
            let r = apart(&turn, way, one, focal);
            let slope: [f64; 5] =
                std::array::from_fn(|k| (apart(&tries[k].0, tries[k].1, one, focal) - r) / 1e-6);
            let weight = 1.0 / (1.0 + (r / SOFT).powi(2));
            for i in 0..5 {
                b[i] -= weight * slope[i] * r;
                for j in 0..5 {
                    a[i * 5 + j] += weight * slope[i] * slope[j];
                }
            }
        }
        for i in 0..5 {
            a[i * 6] += damp * a[i * 6] + 1e-12;
        }
        let Some(step) = solve_even(a, b) else { break };
        let next = times(&turned([step[0], step[1], step[2]]), &turn);
        let ahead: V3 =
            std::array::from_fn(|i| way[i] + step[3] * lean[0][i] + step[4] * lean[1][i]);
        let ahead = ahead.map(|v| v / len(ahead));
        let then = cost(&next, ahead, both, focal);
        if then < now {
            let done = now - then < 1e-7 * now;
            (turn, way, now, damp) = (next, ahead, then, (damp * 0.2).max(1e-9));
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
    (turn, way, now)
}

/// The second camera for one pair, the share of spots that agree, and how wide it looks.
fn second(both: &[Both], focal: f64) -> Option<(View, f64, f64)> {
    let mut found: Option<(super::M3, V3, f64)> = None;
    for x in -1i32..=1 {
        for y in -1i32..=1 {
            for z in 0i32..=1 {
                if (z, y, x) <= (0, 0, 0) {
                    continue;
                }
                let way = [f64::from(x), f64::from(y), f64::from(z)];
                let one = settle(both, way.map(|v| v / len(way)), focal);
                if found.as_ref().is_none_or(|f| one.2 < f.2) {
                    found = Some(one);
                }
            }
        }
    }
    let (turn, way, _) = found?;
    let first = View {
        turn: ONE,
        shift: [0.0; 3],
    };
    let mut best: Option<(View, f64, f64)> = None;
    for shift in [way, way.map(|v| -v)] {
        let view = View { turn, shift };
        let mut wide = Vec::new();
        for one in both
            .iter()
            .filter(|b| apart(&turn, way, b, focal).abs() < WRONG)
        {
            let looks = [(first, one.1), (view, one.2)];
            if let Some(p) = placed(&looks, focal) {
                wide.push(widest(&looks, p));
            }
        }
        let share = wide.len() as f64 / both.len() as f64;
        if best.as_ref().is_none_or(|b| share > b.1) && !wide.is_empty() {
            best = Some((view, share, median(wide)));
        }
    }
    best
}

/// How far the spots are, in picture widths, from where a camera that only turned would show
/// them: three quarters of them are nearer than this.
fn beyond_turning(both: &[Both]) -> f64 {
    let mut least = f64::INFINITY;
    for step in 0..14 {
        let focal = 0.5 * 1.15f64.powi(step);
        let far: Vec<(V3, [f64; 2])> = both
            .iter()
            .map(|b| ([b.1[0] / focal, b.1[1] / focal, 1.0], b.2))
            .collect();
        let turn = refine::turn(&far, focal);
        let view = View {
            turn,
            shift: [0.0; 3],
        };
        let mut left: Vec<f64> = far
            .iter()
            .map(|(p, at)| super::off(&view, *p, *at, focal))
            .collect();
        let most = left.len() * 3 / 4;
        least = least.min(*left.select_nth_unstable_by(most, f64::total_cmp).1);
    }
    least
}

/// Whether the camera travelled at all, seen in key frames far apart.
pub(super) fn travels(shown: &[Vec<(usize, [f64; 2])>], keys: &[usize]) -> bool {
    let hop = (keys.len() / 5).max(1);
    (0..keys.len()).step_by(hop).any(|a| {
        let far = (a + 1..keys.len())
            .rev()
            .map(|b| shared(&shown[keys[a]], &shown[keys[b]]));
        let both = far.into_iter().find(|both| both.len() >= 2 * super::FEWEST);
        both.is_some_and(|both| beyond_turning(&both) > PARTS)
    })
}

/// The pair of key frames to start from, as places in `keys`, and the second one's camera.
pub(super) fn best(
    shown: &[Vec<(usize, [f64; 2])>],
    keys: &[usize],
    focal: f64,
) -> Result<(usize, usize, View), Unsolved> {
    let mut found: Option<(f64, usize, usize, View)> = None;
    let hop = (keys.len() / 6).max(1);
    let mut looked = false;
    for a in (0..keys.len()).step_by(hop) {
        for far in [2, 4, 7, 11, 16] {
            let b = a + far.min(keys.len() - 1);
            if b >= keys.len() {
                break;
            }
            let both = shared(&shown[keys[a]], &shown[keys[b]]);
            if both.len() < 2 * super::FEWEST {
                break;
            }
            looked = true;
            let some = both.len().div_ceil(160);
            let both: Vec<Both> = both.into_iter().step_by(some).collect();
            let Some((view, share, wide)) = second(&both, focal) else {
                continue;
            };
            // Wide looks and agreement both count; past 12 degrees wider brings nothing.
            let score = share * share * wide.min(12.0) * (both.len() as f64).sqrt();
            if share > 0.5 && wide > THIN && found.as_ref().is_none_or(|f| score > f.0) {
                found = Some((score, a, b, view));
            }
        }
    }
    match found {
        Some((_, a, b, view)) => Ok((a, b, view)),
        None if looked => Err(Unsolved::OnlyTurns),
        None => Err(Unsolved::FewSpots),
    }
}
