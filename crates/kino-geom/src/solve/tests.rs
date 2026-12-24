//! Made scenes whose camera is known.

use super::algebra::{times, turned};
use super::*;
use crate::prng::noise1;

/// Even numbers from 0 to 1 that look random and are the same each time.
struct Dice(u64);

impl Dice {
    fn next(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as f64 / (1u64 << 31) as f64
    }
}

const PIXEL: f64 = 1.0 / 1920.0;

/// A handheld walk down a street: `travel` in metres over the clip.
fn walk(frames: usize, travel: f64) -> Vec<View> {
    (0..frames)
        .map(|f| {
            let t = f as f64 / 24.0;
            let k = f as f64 / frames as f64;
            let shake = |channel: i32| noise1(7, channel, t * 1.7);
            let turn = times(
                &turned([0.03 * shake(1), 0.0, 0.0]),
                &turned([0.0, 0.25 * k + 0.03 * shake(9), 0.02 * shake(5)]),
            );
            let eye = [
                travel * (0.6 * k) + travel * 0.02 * shake(3),
                travel * 0.02 * shake(4),
                travel * k,
            ];
            View {
                turn,
                shift: mul(&turn, eye).map(|v| -v),
            }
        })
        .collect()
}

/// Spots on the ground and two walls, seen with half a pixel of noise, and some that walk away.
fn filmed(views: &[View], focal: f64, wrong: f64) -> Vec<Spot> {
    let mut dice = Dice(11);
    let mut spots = Vec::new();
    for i in 0..900 {
        let (a, b, z) = (dice.next(), dice.next(), 3.0 + 22.0 * dice.next());
        let p = match i % 3 {
            0 => [8.0 * a - 4.0, 1.6, z],
            1 => [-4.0 - 0.5 * b, 5.0 * a - 3.4, z],
            _ => [4.0 + 0.5 * b, 5.0 * a - 3.4, z],
        };
        let walks = if dice.next() < wrong { 0.02 } else { 0.0 };
        let mut spot = Spot::default();
        for (frame, view) in views.iter().enumerate() {
            let there = [p[0] + walks * frame as f64, p[1], p[2]];
            if let Some(at) = view.shows(there, focal)
                && at[0].abs() < 0.5
                && at[1].abs() < 0.28
            {
                let mut noise = || (dice.next() - 0.5) * PIXEL;
                spot.seen.push((frame, [at[0] + noise(), at[1] + noise()]));
            } else if !spot.seen.is_empty() {
                break;
            }
        }
        if spot.seen.len() > 6 {
            spots.push(spot);
        }
    }
    spots
}

/// How far a thing put into the shot slides, in pixels of a 1920 wide picture: it is placed by
/// four of its true sightings and must then show where it truly is in every other frame.
fn slides(solved: &Solved, views: &[View], focal: f64) -> f64 {
    let mut worst: f64 = 0.0;
    for p in [[0.0, 1.6, 9.0], [1.5, 0.0, 14.0], [-1.0, 1.6, 20.0]] {
        let looks: Vec<_> = (0..views.len())
            .step_by(views.len() / 4)
            .filter_map(|f| Some((solved.views[f], views[f].shows(p, focal)?)))
            .collect();
        let there = placed(&looks, solved.focal).expect("the thing has a place");
        for (view, truth) in solved.views.iter().zip(views) {
            if let Some(at) = truth.shows(p, focal) {
                worst = worst.max(off(view, there, at, solved.focal) / PIXEL);
            }
        }
    }
    worst
}

#[test]
fn a_thing_put_on_the_street_stays_there_while_the_camera_walks() {
    for (focal, travel) in [(0.75, 3.0), (1.3, 5.0)] {
        let views = walk(120, travel);
        let solved = solve(&filmed(&views, focal, 0.15), 120).expect("the walk is solved");
        let slid = slides(&solved, &views, focal);
        assert!(slid < 2.0, "it slides {slid:.2} pixels");
        assert!(
            (solved.focal / focal - 1.0).abs() < 0.05,
            "focal {} not {focal}",
            solved.focal
        );
        assert!(solved.error < PIXEL, "error {}", solved.error / PIXEL);
    }
}

#[test]
fn a_camera_that_only_turns_is_refused() {
    let views: Vec<View> = walk(60, 3.0)
        .iter()
        .map(|v| View {
            shift: [0.0; 3],
            ..*v
        })
        .collect();
    let spots = filmed(&views, 1.0, 0.0);
    assert_eq!(solve(&spots, 60).err(), Some(Unsolved::OnlyTurns));
}

#[test]
fn a_fast_blurred_swing_does_not_end_the_shot() {
    // The camera swings a quarter radian aside in ten frames and stays there.
    let views: Vec<View> = (walk(120, 4.0).iter().enumerate())
        .map(|(f, v)| {
            let swing = turned([0.0, 0.25 * ((f as f64 - 50.0) / 10.0).clamp(0.0, 1.0), 0.0]);
            View {
                turn: times(&swing, &v.turn),
                shift: mul(&swing, v.shift),
            }
        })
        .collect();
    let mut spots = filmed(&views, 0.9, 0.1);
    let mut dice = Dice(5);
    for (frame, at) in spots.iter_mut().flat_map(|s| s.seen.iter_mut()) {
        if (50..=60).contains(frame) {
            *at = at.map(|v| v + 12.0 * PIXEL * (dice.next() - 0.5));
        }
    }
    let solved = solve(&spots, 120).expect("the shot is solved");
    let calm = |f: &usize| !(48..62).contains(f);
    let middle = |of: &[View]| {
        let eyes: Vec<V3> = (0..120).filter(calm).map(|f| of[f].eye()).collect();
        len(sub(eyes[eyes.len() - 1], eyes[0]))
    };
    let size = middle(&views) / middle(&solved.views);
    let first = |of: &[View], f: usize| mul(&of[0].turn, sub(of[f].eye(), of[0].eye()));
    for f in (0..120).filter(calm) {
        let off = len(sub(
            first(&views, f),
            first(&solved.views, f).map(|v| v * size),
        ));
        assert!(off < 0.08, "frame {f} is {off:.3} m off a 4 m walk");
    }
}

#[test]
fn a_long_slide_past_a_wall_does_not_have_endless_keys() {
    // Each spot is in the picture for 30 frames, so half of them are new every 15.
    let spots: Vec<Spot> = (0..6000)
        .map(|i| {
            let (first, high) = (i / 10, f64::from(i as u32 % 10) / 20.0 - 0.25);
            let seen = (first..(first + 30).min(600))
                .map(|f| (f, [0.5 - (f - first) as f64 / 30.0, high]))
                .collect();
            Spot { seen }
        })
        .collect();
    let many = key_frames(&spots, 600);
    assert!(many.len() <= MOST_KEYS, "{} keys", many.len());
    assert_eq!((many[0], many[many.len() - 1]), (0, 599));
    // Spots seen so briefly that no step is long enough.
    let brief: Vec<Spot> = (0..6000)
        .map(|i| Spot {
            seen: (i / 10..i / 10 + 3)
                .filter(|f| *f < 600)
                .map(|f| (f, [0.1, 0.1]))
                .collect(),
        })
        .collect();
    let few = key_frames(&brief, 600);
    assert!(few.len() <= MOST_KEYS && few.windows(2).all(|w| w[0] < w[1]));
}
