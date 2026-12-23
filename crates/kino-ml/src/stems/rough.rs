//! The rough way to split a song: no model, only arithmetic. Hits are what is short in time and
//! wide in pitch, bass is what is left below 220 Hz, the voice is what sits in the middle of the
//! stereo picture. A real song leaks between all four; it is for a computer without the model.

use std::f64::consts::PI;

use realfft::num_complex::Complex32;

use super::stft::Stft;
use super::{SONG_RATE, SongParts, Stereo, take};

const STFT_SIZE: usize = 2048;
const STFT_HOP: usize = 512;
/// Harmonic median filter kernel length along time (~240 ms).
const HPSS_TIME_KERNEL: usize = 21;
/// Percussive median filter kernel length along frequency (~370 Hz).
const HPSS_FREQ_KERNEL: usize = 17;
/// Linkwitz-Riley 4th-order bass crossover frequency in Hz.
const LR4_BASS_CROSSOVER_HZ: f64 = 220.0;

fn stft() -> Stft {
    let hann = |i| 0.5 * (1.0 - (2.0 * PI * i as f64 / STFT_SIZE as f64).cos());
    Stft::new(STFT_HOP, (0..STFT_SIZE).map(|i| hann(i) as f32).collect())
}

/// Splits a song in three steps: the hits, then the bass, then what is in the middle.
pub fn split(song: &Stereo) -> SongParts {
    let mut left_over = song.clone();
    let drums = hits(&left_over);
    take(&mut left_over, &drums);
    let low = |side| zero_phase_lr4_lowpass(side, f64::from(SONG_RATE), LR4_BASS_CROSSOVER_HZ);
    let bass = left_over.each_ref().map(|side| low(side));
    take(&mut left_over, &bass);
    let voice = centered_voice(&left_over);
    SongParts::new(song, drums, bass, [voice.clone(), voice])
}

/// Forward-backward 2nd-order Butterworth lowpass = exact zero-phase 4th-order Linkwitz-Riley.
fn zero_phase_lr4_lowpass(samples: &[f32], sample_rate: f64, cutoff_hz: f64) -> Vec<f32> {
    let n = samples.len();
    if n == 0 {
        return Vec::new();
    }
    let fc = cutoff_hz.clamp(20.0, sample_rate * 0.45);
    let w0 = 2.0 * PI * fc / sample_rate;
    let cos_w = w0.cos();
    let sin_w = w0.sin();
    let alpha = sin_w / (2.0 * std::f64::consts::FRAC_1_SQRT_2); // Q = 1/sqrt(2) Butterworth

    let b0 = (1.0 - cos_w) * 0.5;
    let b1 = 1.0 - cos_w;
    let b2 = (1.0 - cos_w) * 0.5;
    let a0 = 1.0 + alpha;
    let a1 = -2.0 * cos_w;
    let a2 = 1.0 - alpha;

    let nb0 = b0 / a0;
    let nb1 = b1 / a0;
    let nb2 = b2 / a0;
    let na1 = a1 / a0;
    let na2 = a2 / a0;

    let run_biquad = |input: &[f64]| -> Vec<f64> {
        let mut out = vec![0.0_f64; input.len()];
        let mut z1 = 0.0_f64;
        let mut z2 = 0.0_f64;
        for (i, &x) in input.iter().enumerate() {
            let y = nb0 * x + z1;
            z1 = nb1 * x - na1 * y + z2;
            z2 = nb2 * x - na2 * y;
            out[i] = y;
        }
        out
    };

    // Reflect-pad edges slightly to avoid boundary transients during forward-backward filtering.
    let pad = 256usize.min(n.saturating_sub(1));
    let mut padded = Vec::with_capacity(n + 2 * pad);
    for i in (1..=pad).rev() {
        padded.push(samples[i] as f64);
    }
    for &s in samples {
        padded.push(s as f64);
    }
    for i in 1..=pad {
        padded.push(samples[n - 1 - i] as f64);
    }

    let fwd = run_biquad(&padded);
    let mut rev_in = fwd;
    rev_in.reverse();
    let mut bwd = run_biquad(&rev_in);
    bwd.reverse();

    bwd[pad..pad + n].iter().map(|&v| v as f32).collect()
}

fn median(values: &mut [f32]) -> f32 {
    let mid = values.len() / 2;
    values.select_nth_unstable_by(mid, f32::total_cmp);
    values[mid]
}

/// The short, wide-band part of both channels: each moment of each pitch goes to the hits by how
/// much louder it is beside its neighbors in pitch than beside its neighbors in time.
fn hits([left, right]: &Stereo) -> Stereo {
    let stft = stft();
    let (mut l, mut r) = (stft.forward(left), stft.forward(right));
    let bins = stft.bins();
    let frames = l.len() / bins;
    let loud: Vec<f32> = (l.iter().zip(&r))
        .map(|(l, r)| (l.norm_sqr() + r.norm_sqr()).sqrt())
        .collect();
    let mut near = Vec::with_capacity(HPSS_TIME_KERNEL.max(HPSS_FREQ_KERNEL));
    for frame in 0..frames {
        for bin in 0..bins {
            let at = frame * bins + bin;
            let around = |i: usize, kernel: usize, count: usize| {
                i.saturating_sub(kernel / 2)..(i + kernel / 2 + 1).min(count)
            };
            near.clear();
            near.extend(around(frame, HPSS_TIME_KERNEL, frames).map(|f| loud[f * bins + bin]));
            let held = median(&mut near).powi(2);
            near.clear();
            near.extend(around(bin, HPSS_FREQ_KERNEL, bins).map(|b| loud[frame * bins + b]));
            let hit = median(&mut near).powi(2);
            let share = hit / (hit + held + f32::MIN_POSITIVE);
            l[at] *= share;
            r[at] *= share;
        }
    }
    [l, r].map(|spectra| stft.inverse(spectra, left.len()))
}

fn vocal_band_weight(freq_hz: f64) -> f64 {
    if freq_hz <= 180.0 {
        0.0
    } else if freq_hz < 300.0 {
        let u = (freq_hz - 180.0) / 120.0;
        0.5 * (1.0 - (PI * u).cos())
    } else if freq_hz <= 4500.0 {
        1.0
    } else if freq_hz < 8500.0 {
        let u = (freq_hz - 4500.0) / 4000.0;
        0.1 + 0.9 * 0.5 * (1.0 + (PI * u).cos())
    } else {
        0.1
    }
}

/// What both channels share in the range of a voice, as one channel.
fn centered_voice([left, right]: &Stereo) -> Vec<f32> {
    let half = |side: f32| -> Vec<f32> {
        (left.iter().zip(right))
            .map(|(l, r)| 0.5 * (l + side * r))
            .collect()
    };
    let stft = stft();
    let (mut middle, sides) = (stft.forward(&half(1.0)), stft.forward(&half(-1.0)));
    let bins = stft.bins();
    let bin_hz = f64::from(SONG_RATE) / STFT_SIZE as f64;
    let weights: Vec<f32> = (0..bins)
        .map(|bin| vocal_band_weight(bin as f64 * bin_hz) as f32)
        .collect();
    let share = |middle: Complex32, side: Complex32| {
        let middle = middle.norm_sqr();
        (middle - side.norm_sqr()).max(0.0) / (middle + f32::MIN_POSITIVE)
    };
    for (i, (value, side)) in middle.iter_mut().zip(&sides).enumerate() {
        *value *= share(*value, *side) * weights[i % bins];
    }
    stft.inverse(middle, left.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How loud one tone is in a sound.
    fn tone(sound: &[f32], hz: f64) -> f64 {
        let (mut cos, mut sin) = (0.0, 0.0);
        for (i, s) in sound.iter().enumerate() {
            let phase = 2.0 * PI * hz * i as f64 / f64::from(SONG_RATE);
            cos += f64::from(*s) * phase.cos();
            sin += f64::from(*s) * phase.sin();
        }
        2.0 * cos.hypot(sin) / sound.len() as f64
    }

    #[test]
    fn a_made_up_song_splits_into_its_four_parts() {
        // A low tone and a voice in the middle, a pad wide to both sides, and three short hits.
        let length = 3 * SONG_RATE as usize / 2;
        let (bass, voice, pad) = (80.0, 2_000.0, 650.0);
        let wave = |i: usize, hz: f64| (2.0 * PI * hz * i as f64 / f64::from(SONG_RATE)).sin();
        let mut song = [1.0, -1.0].map(|side| -> Vec<f32> {
            (0..length)
                .map(|i| 0.25 * wave(i, bass) + 0.22 * wave(i, voice) + side * 0.2 * wave(i, pad))
                .map(|s| s as f32)
                .collect()
        });
        let hits_at = [11_000, 33_000, 55_000];
        let mut noise = 0x9E37_79B9_7F4A_7C15_u64;
        for at in hits_at {
            for i in 0..240 {
                noise = noise
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1);
                let burst = (noise >> 33) as f64 / f64::from(u32::MAX >> 1) * 2.0 - 1.0;
                let hit = (0.45 * burst * (-(i as f64) / 48.0).exp()) as f32;
                song.iter_mut().for_each(|side| side[at + i] += hit);
            }
        }

        let parts = split(&song);
        let left = |part: &Stereo, hz| tone(&part[0], hz);
        assert!(left(&parts.bass, bass) > 5.0 * left(&parts.vocals, bass));
        assert!(left(&parts.bass, bass) > 5.0 * left(&parts.other, bass));
        assert!(left(&parts.vocals, voice) > 5.0 * left(&parts.bass, voice));
        assert!(left(&parts.vocals, voice) > 5.0 * left(&parts.other, voice));
        assert!(left(&parts.other, pad) > 10.0 * left(&parts.vocals, pad));
        assert!(left(&parts.other, pad) > 10.0 * left(&parts.bass, pad));
        let loud = |at: usize| {
            parts.drums[0][at..at + 160]
                .iter()
                .map(|s| s * s)
                .sum::<f32>()
        };
        assert!(
            loud(hits_at[1]) > 16.0 * loud(22_000),
            "drums only on the hits"
        );
        for i in 0..length {
            let sum = [&parts.drums, &parts.bass, &parts.vocals, &parts.other];
            let sum: f32 = sum.iter().map(|part| part[1][i]).sum();
            assert!(
                (sum - song[1][i]).abs() < 1e-4,
                "the parts add up to the song"
            );
        }
    }
}
