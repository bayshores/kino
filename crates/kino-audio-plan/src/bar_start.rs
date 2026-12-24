//! Which beat starts the bar. A tempo gives the beats, not where the count of four begins, so this
//! votes with what players do on the first beat: the chord and the bass note change there, and the
//! kick is strongest.

use std::f64::consts::PI;

use kino_schema::CueBand;

use crate::beats::{BEATS_PER_BAR, ONSET_REACH, Onset, fft};
use crate::common::round3;

/// Chords and bass notes are measured at about this rate: nothing above 2 kHz is needed.
const NOTE_RATE: f64 = 5_500.0;
const NOTE_FRAME: usize = 1024;
const NOTE_HOP: usize = 256;
const CHORD_HZ: [f64; 2] = [130.0, 2000.0];
const BASS_HZ: [f64; 2] = [35.0, 200.0];
/// A frame may start this much before its beat, and end this much after it, in seconds.
const EDGE: f64 = 0.01;
/// Fewer beats than this (8 bars) say too little.
const MIN_BEATS: usize = 32;

pub(crate) type Votes = [f64; BEATS_PER_BAR];

/// How much of `values` falls on each of the four places in the bar, 0 when all are equal. A beat
/// where nothing could be measured (NaN) does not count.
fn shares(values: &[f64]) -> Votes {
    let mut sums = [0.0; BEATS_PER_BAR];
    let mut counts = [0.0_f64; BEATS_PER_BAR];
    for (index, value) in values.iter().enumerate().filter(|(_, v)| !v.is_nan()) {
        sums[index % BEATS_PER_BAR] += value;
        counts[index % BEATS_PER_BAR] += 1.0;
    }
    let means: Vec<f64> = (0..BEATS_PER_BAR)
        .map(|p| sums[p] / counts[p].max(1.0))
        .collect();
    let total: f64 = means.iter().sum();
    let mut out = [0.0; BEATS_PER_BAR];
    if total > 0.0 {
        for (slot, mean) in out.iter_mut().zip(means) {
            *slot = mean / total - 1.0 / BEATS_PER_BAR as f64;
        }
    }
    out
}

fn unit(mut notes: [f64; 12]) -> [f64; 12] {
    let size = notes.iter().map(|v| v * v).sum::<f64>().sqrt();
    if size > 0.0 {
        notes.iter_mut().for_each(|v| *v /= size);
    }
    notes
}

fn change(a: &[f64; 12], b: &[f64; 12]) -> f64 {
    1.0 - a.iter().zip(b).map(|(a, b)| a * b).sum::<f64>()
}

/// The 12 notes of each beat, for the chords and for the bass.
fn notes_of_beats(samples: &[f32], rate: f64, beats: &[f64]) -> [Vec<[f64; 12]>; 2] {
    let every = ((rate / NOTE_RATE).floor() as usize).max(1);
    let small: Vec<f64> = samples
        .chunks_exact(every)
        .map(|part| part.iter().map(|&s| f64::from(s)).sum::<f64>() / every as f64)
        .collect();
    let rate = rate / every as f64;
    let note_in = |range: [f64; 2], bin: usize| {
        let hz = bin as f64 * rate / NOTE_FRAME as f64;
        (bin > 0 && (range[0]..=range[1]).contains(&hz))
            .then(|| ((12.0 * (hz / 440.0).log2()).round() as i32).rem_euclid(12) as usize)
    };
    let notes: Vec<[Option<usize>; 2]> = (0..NOTE_FRAME / 2)
        .map(|bin| [note_in(CHORD_HZ, bin), note_in(BASS_HZ, bin)])
        .collect();
    let window: Vec<f64> = (0..NOTE_FRAME)
        .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / NOTE_FRAME as f64).cos())
        .collect();
    let mut sums = [vec![[0.0; 12]; beats.len()], vec![[0.0; 12]; beats.len()]];
    let (mut re, mut im) = (vec![0.0; NOTE_FRAME], vec![0.0; NOTE_FRAME]);
    let mut beat = 0;
    for start in (0..small.len().saturating_sub(NOTE_FRAME)).step_by(NOTE_HOP) {
        // Only sound from inside one beat: a loud hit would leak into the beat before it.
        let from = start as f64 / rate + EDGE;
        while beat + 1 < beats.len() && beats[beat + 1] <= from {
            beat += 1;
        }
        let next = beats.get(beat + 1).copied().unwrap_or(f64::INFINITY);
        if from < beats[0] || from + NOTE_FRAME as f64 / rate > next + 2.0 * EDGE {
            continue;
        }
        for i in 0..NOTE_FRAME {
            re[i] = small[start + i] * window[i];
            im[i] = 0.0;
        }
        fft(&mut re, &mut im);
        for (bin, places) in notes.iter().enumerate() {
            let size = (re[bin] * re[bin] + im[bin] * im[bin]).sqrt();
            for (sum, note) in sums.iter_mut().zip(places) {
                if let Some(note) = note {
                    sum[beat][*note] += size;
                }
            }
        }
    }
    sums.map(|list| list.into_iter().map(unit).collect())
}

/// How new the notes are on each beat: against the beat before, and two beats against two. NaN
/// where there are no beats to compare.
fn changes(notes: &[[f64; 12]]) -> [Vec<f64>; 2] {
    let two = |a: usize| {
        let mut sum = notes[a];
        sum.iter_mut().zip(notes[a + 1]).for_each(|(s, v)| *s += v);
        unit(sum)
    };
    let next = (0..notes.len())
        .map(|i| {
            if i == 0 {
                f64::NAN
            } else {
                change(&notes[i - 1], &notes[i])
            }
        })
        .collect();
    let pair = (0..notes.len())
        .map(|i| {
            if i < 2 || i + 1 >= notes.len() {
                f64::NAN
            } else {
                change(&two(i - 2), &two(i))
            }
        })
        .collect();
    [next, pair]
}

/// The strength of the hits on each beat that `pick` counts.
fn hits_on(beats: &[f64], onsets: &[Onset], pick: impl Fn(&Onset) -> f64) -> Vec<f64> {
    let mut cursor = 0;
    beats
        .iter()
        .map(|&time| {
            while cursor < onsets.len() && onsets[cursor].time < time - ONSET_REACH {
                cursor += 1;
            }
            onsets[cursor..]
                .iter()
                .take_while(|hit| hit.time <= time + ONSET_REACH)
                .map(|hit| hit.weight.unwrap_or(0.0) * pick(hit))
                .sum()
        })
        .collect()
}

/// How strongly each place in the bar looks like its first beat, the highest wins; none for a song
/// too short to tell. The weights were fitted on 84 songs marked by a reference beat tracker: on
/// songs left out of the fit, 90% agree.
pub(crate) fn bar_votes(
    samples: &[f32],
    rate: f64,
    beats: &[f64],
    onsets: &[Onset],
) -> Option<Votes> {
    if beats.len() < MIN_BEATS {
        return None;
    }
    let [chords, bass] = notes_of_beats(samples, rate, beats);
    let [chord, chord_pair] = changes(&chords);
    let [note, note_pair] = changes(&bass);
    let kick = hits_on(beats, onsets, |hit| hit.low);
    let middle = hits_on(beats, onsets, |hit| {
        f64::from(u8::from(hit.band == Some(CueBand::Mid)))
    });
    let mut votes = [0.0; BEATS_PER_BAR];
    for (list, weight) in [
        (chord, 8.0),
        (chord_pair, 14.0),
        (note, 5.0),
        (note_pair, 2.0),
        (kick, 4.0),
        // The snare is on the second and fourth beat.
        (middle, -3.0),
    ] {
        for (vote, share) in votes.iter_mut().zip(shares(&list)) {
            *vote += weight * share;
        }
    }
    Some(votes.map(round3))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Notes with no pattern favor no place in the bar, also in a short song.
    #[test]
    fn beats_without_a_measured_change_do_not_vote() {
        let mut seed = 7_u64;
        let mut random = || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) as f64 / (1_u64 << 31) as f64
        };
        let mut wins = [0; BEATS_PER_BAR];
        for _ in 0..2000 {
            let notes: Vec<[f64; 12]> = (0..MIN_BEATS)
                .map(|_| unit(std::array::from_fn(|_| random())))
                .collect();
            let [next, pair] = changes(&notes).map(|list| shares(&list));
            let score = |p: usize| 8.0 * next[p] + 14.0 * pair[p];
            let best = (1..BEATS_PER_BAR).fold(0, |a, b| if score(b) > score(a) { b } else { a });
            wins[best] += 1;
        }
        assert!(wins.iter().all(|&n| (400..600).contains(&n)), "{wins:?}");
    }
}
