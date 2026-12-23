//! Splits a song with SCNet (small), on this computer. The weights are the authors' own
//! (<https://github.com/starrytong/SCNet>, MIT), as a 13 MB ONNX file.
//!
//! The model hears 11 seconds at a time, so a song goes through it in pieces that overlap by
//! half, and each piece fades into the next.

use std::path::Path;

use ort::value::TensorRef;
use realfft::num_complex::Complex32;

use super::stft::Stft;
use super::{SONG_RATE, SongParts, Stereo};
use crate::MlError;
use crate::onnx::{OnnxRuntimeManager, OnnxSessionConfig};

/// One piece: 11 seconds.
const PIECE: usize = 11 * SONG_RATE as usize;
const STEP: usize = PIECE / 2;
const FADE: usize = PIECE / 10;
/// The spectra the model reads: how long, how far apart, how many of one piece.
const SIZE: usize = 4_096;
const HOP: usize = 1_024;
const FRAMES: usize = 476;
const BINS: usize = SIZE / 2 + 1;
/// One number for each pitch and moment.
const PLANE: usize = BINS * FRAMES;
/// Left and right, each as a real and an imaginary plane.
const PLANES: usize = 4;
/// The model's parts in its order. The third ("other") is not read: it is the rest of the song.
const PARTS: usize = 4;
const READ: [usize; 3] = [0, 1, 3];

/// Splits a song with the model file `model`: about 1 s for 6 s of song.
pub fn split(
    runtime: &OnnxRuntimeManager,
    model: &Path,
    song: &Stereo,
) -> Result<SongParts, MlError> {
    // Core ML does not finish on this kind of model, and the kept memory would be 1 GB more.
    let config = OnnxSessionConfig {
        use_coreml: false,
        keep_memory: false,
        ..OnnxSessionConfig::default()
    };
    let mut session = runtime.load_session(model, Some(&config))?;
    in_pieces(song, |piece| {
        let failed = |e: ort::Error| MlError::Ml(format!("splitting the song failed: {e}"));
        let input = TensorRef::from_array_view(([1, PLANES, BINS, FRAMES], piece.as_slice()))
            .map_err(failed)?;
        let outputs = session.run(ort::inputs![input]).map_err(failed)?;
        let (_, parts) = outputs[0].try_extract_tensor::<f32>().map_err(failed)?;
        Ok(parts.to_vec())
    })
}

/// Sends a song through `run` piece by piece and joins the answers.
fn in_pieces(
    song: &Stereo,
    mut run: impl FnMut(Vec<f32>) -> Result<Vec<f32>, MlError>,
) -> Result<SongParts, MlError> {
    let length = song[0].len();
    // The model expects every song equally loud.
    let mono = || (song[0].iter().zip(&song[1])).map(|(l, r)| f64::from(l + r) / 2.0);
    let count = length.max(1) as f64;
    let mean = mono().sum::<f64>() / count;
    let spread = (mono().map(|s| (s - mean).powi(2)).sum::<f64>() / count).sqrt();
    let (mean, spread) = (mean as f32, spread as f32 + 1e-8);

    // No window: the model was trained without one. Its spectra are scaled by the root of their
    // length.
    let stft = Stft::new(HOP, vec![1.0; SIZE]);
    let scale = (SIZE as f32).sqrt();
    let mut joined = [(); READ.len()].map(|()| [vec![0.0_f32; length], vec![0.0_f32; length]]);
    let mut weight = vec![0.0_f32; length];
    let mut from = 0;
    loop {
        let to = (from + PIECE).min(length);
        let mut input = vec![0.0; PLANES * PLANE];
        for (channel, planes) in song.iter().zip(input.as_chunks_mut::<{ 2 * PLANE }>().0) {
            let mut piece: Vec<f32> = (channel[from..to].iter())
                .map(|s| (s - mean) / spread)
                .collect();
            piece.resize((FRAMES - 1) * HOP, 0.0);
            let (re, im) = planes.split_at_mut(PLANE);
            for (i, value) in stft.forward(&piece).iter().enumerate() {
                let at = i % BINS * FRAMES + i / BINS;
                re[at] = value.re / scale;
                im[at] = value.im / scale;
            }
        }
        let parts = run(input)?;
        if parts.len() != PARTS * PLANES * PLANE {
            return Err(MlError::Ml("the song model gave another size".into()));
        }
        let fade = |i: usize| ((i + 1).min(PIECE - i) as f32 / FADE as f32).min(1.0);
        for (part, sides) in READ.iter().zip(&mut joined) {
            for (side, out) in sides.iter_mut().enumerate() {
                let (re, im) =
                    parts[(part * PLANES + side * 2) * PLANE..][..2 * PLANE].split_at(PLANE);
                let spectra = (0..PLANE)
                    .map(|i| i % BINS * FRAMES + i / BINS)
                    .map(|at| Complex32::new(re[at], im[at]) * scale)
                    .collect();
                let sound = stft.inverse(spectra, to - from);
                for (i, (out, s)) in out[from..to].iter_mut().zip(sound).enumerate() {
                    *out += s * fade(i) * spread;
                }
            }
        }
        for (i, weight) in weight[from..to].iter_mut().enumerate() {
            *weight += fade(i);
        }
        if to == length {
            break;
        }
        from += STEP;
    }

    for side in joined.iter_mut().flatten() {
        side.iter_mut().zip(&weight).for_each(|(s, w)| *s /= w);
    }
    let [drums, bass, vocals] = joined;
    Ok(SongParts::new(song, drums, bass, vocals))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_song_goes_through_in_pieces_and_comes_back_whole() {
        // 26 s: more than two pieces, and no whole number of them.
        let length = 26 * SONG_RATE as usize + 123;
        let song = [441.0, 1_000.0].map(|hz: f32| -> Vec<f32> {
            (0..length)
                .map(|i| 0.3 * (std::f32::consts::TAU * hz * i as f32 / SONG_RATE as f32).sin())
                .collect()
        });
        let mut pieces = 0;
        // A "model" that hears half of everything as drums, a quarter as bass and no voice.
        let parts = in_pieces(&song, |piece| {
            assert_eq!(piece.len(), PLANES * PLANE, "however long the song is");
            pieces += 1;
            let shares = [0.5, 0.25, 9.0, 0.0];
            Ok((shares.iter())
                .flat_map(|share| piece.iter().map(move |v| v * share))
                .collect())
        })
        .expect("split");
        assert_eq!(pieces, 4);
        let parts = [parts.drums, parts.bass, parts.vocals, parts.other];
        for (part, share) in parts.iter().zip([0.5, 0.25, 0.0, 0.25]) {
            for (part, song) in part.iter().zip(&song) {
                assert_eq!(part.len(), length);
                let far = (part.iter().zip(song))
                    .map(|(p, s)| (p - s * share).abs())
                    .fold(0.0, f32::max);
                assert!(far < 1e-4, "{far} away from {share} of the song");
            }
        }
    }
}
