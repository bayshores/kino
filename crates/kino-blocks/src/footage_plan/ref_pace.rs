//! How fast a video should cut by default, from the references it studied
//! (`engine/footage/refPace.js`): the median shot and the longest hold.

use super::input::num;
use super::json::J;
use super::pace::{FREE_BEAT, PROMO};
use super::{jmax, jmin, order, round_to};
use serde_json::Value;

pub const BEAT_STEPS: [f64; 4] = [1.0, 2.0, 4.0, 8.0];
pub const SHOT_LEAST: f64 = 0.4;
pub const SHOT_MOST: f64 = 8.0;
const BEATS_LEAST: usize = 3;

/// `medianOf(values)`.
pub fn median_of(values: &[f64]) -> Option<f64> {
    let mut sorted: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if sorted.is_empty() {
        return None;
    }
    sorted.sort_by(|a, b| order(a - b));
    let middle = sorted.len() / 2;
    Some(if sorted.len() % 2 == 1 {
        sorted[middle]
    } else {
        (sorted[middle - 1] + sorted[middle]) / 2.0
    })
}

/// `shotLengths(cuts, seconds)`.
pub fn shot_lengths(cuts: &[f64], seconds: f64) -> Vec<f64> {
    let mut edges = vec![0.0];
    edges.extend(
        cuts.iter()
            .copied()
            .filter(|&time| time > 0.0 && time < seconds),
    );
    edges.push(seconds);
    edges.sort_by(|a, b| order(a - b));
    edges.windows(2).map(|pair| pair[1] - pair[0]).collect()
}

/// `beatSecondsOf(beats)`.
pub fn beat_seconds_of(beats: &[f64]) -> Option<f64> {
    let mut times: Vec<f64> = beats.iter().copied().filter(|v| v.is_finite()).collect();
    times.sort_by(|a, b| order(a - b));
    if times.len() < BEATS_LEAST {
        return None;
    }
    median_of(
        &times
            .windows(2)
            .map(|pair| pair[1] - pair[0])
            .collect::<Vec<_>>(),
    )
}

/// `nearestBeats(beats)`.
pub fn nearest_beats(beats: f64) -> f64 {
    if !(beats > 0.0) {
        return BEAT_STEPS[0];
    }
    BEAT_STEPS[1..].iter().fold(BEAT_STEPS[0], |best, &step| {
        if (beats / step).ln().abs() < (beats / best).ln().abs() {
            step
        } else {
            best
        }
    })
}

fn numbers_of(value: &Value) -> Vec<f64> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .map(|v| v.as_f64().unwrap_or(f64::NAN))
        .collect()
}

/// `shotStats(cuts, seconds, beatSeconds)`: (median, medianBeats {exact, near, beatSeconds}).
pub fn shot_stats(
    cuts: &[f64],
    seconds: f64,
    beat_seconds: Option<f64>,
) -> (Option<f64>, Option<(f64, f64, f64)>) {
    let Some(median) = median_of(&shot_lengths(cuts, seconds)) else {
        return (None, None);
    };
    let beat = beat_seconds.filter(|b| *b > 0.0);
    let beats = beat.map(|b| {
        let exact = median / b;
        (round_to(exact, 2), nearest_beats(exact), round_to(b, 3))
    });
    (Some(round_to(median, 2)), beats)
}

struct Measured {
    id: J,
    median: f64,
    beats_exact: Option<f64>,
    longest: f64,
}

fn sourced(mut value: J, source: &str, ids: Vec<J>) -> J {
    value.set("source", J::from(source));
    value.set("ids", J::Arr(ids));
    value
}

/// `defaultPace(refs, {beatSeconds})`.
pub fn default_pace(refs: &Value, beat_seconds: Option<f64>) -> J {
    let song_beat = beat_seconds.filter(|b| *b > 0.0);
    let measured: Vec<Measured> = refs
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| super::input::truthy(Some(r)))
        .filter_map(|r| {
            let numbers = r.get("numbers").filter(|n| super::input::truthy(Some(n)))?;
            let longest = num(numbers.get("longest").unwrap_or(&Value::Null), "seconds")
                .filter(|s| *s > 0.0)
                .unwrap_or(0.0);
            let has_median = numbers.get("median").is_some_and(|m| !m.is_null());
            let (median, beats_exact) = if has_median {
                let exact = numbers
                    .get("medianBeats")
                    .filter(|b| super::input::truthy(Some(b)))
                    .map(|b| num(b, "exact").unwrap_or(f64::NAN));
                (num(numbers, "median").unwrap_or(f64::NAN), exact)
            } else {
                let bpm = num(r, "bpm").filter(|b| *b > 0.0);
                let (median, beats) = shot_stats(
                    &numbers_of(numbers.get("cuts").unwrap_or(&Value::Null)),
                    num(numbers, "seconds").unwrap_or(f64::NAN),
                    bpm.map(|b| 60.0 / b),
                );
                (median.unwrap_or(f64::NAN), beats.map(|b| b.0))
            };
            (median > 0.0).then(|| Measured {
                id: J::from(r.get("id").unwrap_or(&Value::Null)),
                median,
                beats_exact,
                longest,
            })
        })
        .collect();
    let longest = measured.iter().fold(0.0, |most, r| jmax(most, r.longest));
    let hold = if longest > 0.0 {
        sourced(
            J::obj([
                ("seconds", J::Num(jmin(longest, SHOT_MOST))),
                ("exact", J::Num(longest)),
            ]),
            "ref",
            measured
                .iter()
                .filter(|r| r.longest == longest)
                .map(|r| r.id.clone())
                .collect(),
        )
    } else {
        sourced(
            J::obj([
                ("seconds", J::Num(PROMO.hero)),
                ("exact", J::Num(PROMO.hero)),
            ]),
            "today",
            Vec::new(),
        )
    };
    let ids = |list: &[&Measured]| list.iter().map(|r| r.id.clone()).collect::<Vec<_>>();
    if measured.is_empty() {
        let shot = match song_beat {
            Some(beat) => J::obj([
                (
                    "seconds",
                    J::Num(round_to(jmin(PROMO.beats * beat, SHOT_MOST), 2)),
                ),
                ("beats", J::Num(PROMO.beats)),
                ("exact", J::Num(PROMO.beats)),
            ]),
            None => J::obj([
                ("seconds", J::Num(FREE_BEAT)),
                ("beats", J::Null),
                ("exact", J::Num(FREE_BEAT)),
            ]),
        };
        return J::obj([("shot", sourced(shot, "today", Vec::new())), ("hold", hold)]);
    }
    let all: Vec<&Measured> = measured.iter().collect();
    let medians: Vec<f64> = measured.iter().map(|r| r.median).collect();
    let Some(beat) = song_beat else {
        let exact = round_to(median_of(&medians).unwrap_or(f64::NAN), 2);
        let seconds = jmax(SHOT_LEAST, jmin(SHOT_MOST, exact));
        let shot = J::obj([
            ("seconds", J::Num(seconds)),
            ("beats", J::Null),
            ("exact", J::Num(exact)),
        ]);
        return J::obj([("shot", sourced(shot, "ref", ids(&all))), ("hold", hold)]);
    };
    let with_beat: Vec<&Measured> = measured
        .iter()
        .filter(|r| r.beats_exact.is_some())
        .collect();
    let used = if with_beat.is_empty() {
        &all
    } else {
        &with_beat
    };
    let exact = round_to(
        if with_beat.is_empty() {
            median_of(&medians).unwrap_or(f64::NAN) / beat
        } else {
            median_of(
                &with_beat
                    .iter()
                    .map(|r| r.beats_exact.unwrap_or(f64::NAN))
                    .collect::<Vec<_>>(),
            )
            .unwrap_or(f64::NAN)
        },
        2,
    );
    let mut beats = nearest_beats(exact);
    while beats > 1.0 && beats * beat > SHOT_MOST {
        beats /= 2.0;
    }
    let shot = J::obj([
        (
            "seconds",
            J::Num(round_to(jmin(beats * beat, SHOT_MOST), 2)),
        ),
        ("beats", J::Num(beats)),
        ("exact", J::Num(exact)),
    ]);
    J::obj([("shot", sourced(shot, "ref", ids(used))), ("hold", hold)])
}
