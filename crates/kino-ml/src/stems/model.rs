//! Splits a song with SCNet (<https://github.com/starrytong/SCNet>), whoever runs the model: this
//! turns the song into what the model reads and its answers into sound.
//!
//! The model hears 11 seconds at a time, so a song goes through it in pieces that overlap by
//! half, and each piece fades into the next.

use realfft::num_complex::Complex32;

use super::stft::Stft;
use super::{SONG_RATE, SongParts, Stereo, in_it};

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
const DRUMS: usize = 0;
const BASS: usize = 1;
const VOCALS: usize = 3;

/// Splits a song. `run` shows the model one piece (its spectra, `PLANES * PLANE` numbers) and gives
/// its answer (`PARTS` times as many).
///
/// The voice goes through a second time by itself: the first time it keeps a little of the band,
/// which is heard between the sung lines. What the second time takes out is in the rest.
pub fn split(
    song: &Stereo,
    mut run: impl FnMut(&[f32]) -> Result<Vec<f32>, String>,
) -> Result<SongParts, String> {
    let [drums, bass, mut vocals] = in_pieces(song, [DRUMS, BASS, VOCALS], &mut run)?;
    if in_it(&vocals, song) {
        [vocals] = in_pieces(&vocals, [VOCALS], &mut run)?;
    }
    Ok(SongParts::new(song, drums, bass, vocals))
}

/// Sends a sound through `run` piece by piece and joins the parts `read` of the answers.
fn in_pieces<const N: usize>(
    song: &Stereo,
    read: [usize; N],
    run: &mut impl FnMut(&[f32]) -> Result<Vec<f32>, String>,
) -> Result<[Stereo; N], String> {
    let length = song[0].len();
    // No window: the model was trained without one. Its spectra are scaled by the root of their
    // length.
    let stft = Stft::new(HOP, vec![1.0; SIZE]);
    let scale = (SIZE as f32).sqrt();
    let mut joined = read.map(|_| [vec![0.0_f32; length], vec![0.0_f32; length]]);
    let mut input = vec![0.0; PLANES * PLANE];
    let mut weight = vec![0.0_f32; length];
    let mut from = 0;
    loop {
        let to = (from + PIECE).min(length);
        for (channel, planes) in song.iter().zip(input.as_chunks_mut::<{ 2 * PLANE }>().0) {
            let mut piece = channel[from..to].to_vec();
            piece.resize((FRAMES - 1) * HOP, 0.0);
            let (re, im) = planes.split_at_mut(PLANE);
            for (i, value) in stft.forward(&piece).iter().enumerate() {
                let at = i % BINS * FRAMES + i / BINS;
                re[at] = value.re / scale;
                im[at] = value.im / scale;
            }
        }
        let parts = run(&input)?;
        if parts.len() != PARTS * PLANES * PLANE {
            return Err("the song model gave another size".into());
        }
        let fade = |i: usize| ((i + 1).min(PIECE - i) as f32 / FADE as f32).min(1.0);
        for (part, sides) in read.iter().zip(&mut joined) {
            for (side, out) in sides.iter_mut().enumerate() {
                let (re, im) =
                    parts[(part * PLANES + side * 2) * PLANE..][..2 * PLANE].split_at(PLANE);
                let spectra = (0..PLANE)
                    .map(|i| i % BINS * FRAMES + i / BINS)
                    .map(|at| Complex32::new(re[at], im[at]) * scale)
                    .collect();
                let sound = stft.inverse(spectra, to - from);
                for (i, (out, s)) in out[from..to].iter_mut().zip(sound).enumerate() {
                    *out += s * fade(i);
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
    Ok(joined)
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
        // A "model" that hears a quarter of everything as drums, as bass and as the rest, and half
        // of it as voice.
        let parts = split(&song, |piece| {
            assert_eq!(piece.len(), PLANES * PLANE, "however long the song is");
            pieces += 1;
            let shares = [0.25, 0.25, 0.25, 0.5];
            Ok((shares.iter())
                .flat_map(|share| piece.iter().map(move |v| v * share))
                .collect())
        })
        .expect("split");
        assert_eq!(pieces, 8, "the voice goes through again");
        let parts = [parts.drums, parts.bass, parts.vocals, parts.other];
        for (part, share) in parts.iter().zip([0.25, 0.25, 0.25, 0.25]) {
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
