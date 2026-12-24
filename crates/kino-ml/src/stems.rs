//! Splits a song into its drums, its bass, its voices and the rest, on this computer: with a model
//! when it is here, else roughly. The parts are as long as the song and add up to it.

mod model;
mod rough;
mod stft;

pub use model::split as split_song;
pub use rough::split as split_song_roughly;

/// Samples a second of a song to split and of its parts: what the model was trained at.
pub const SONG_RATE: u32 = 44_100;

/// The left and the right channel, equally long.
pub type Stereo = [Vec<f32>; 2];

pub struct SongParts {
    pub drums: Stereo,
    pub bass: Stereo,
    pub vocals: Stereo,
    /// The song without the three above.
    pub other: Stereo,
}

/// A part this much quieter than its song is not in it: a model leaves a trace of every part.
const NOT_IN_IT_DB: f64 = -40.0;

impl SongParts {
    fn new(song: &Stereo, drums: Stereo, bass: Stereo, vocals: Stereo) -> Self {
        let mut other = song.clone();
        let [drums, bass, vocals] = [drums, bass, vocals].map(|mut part| {
            let in_it = in_it(&part, song);
            for sample in part.iter_mut().flatten() {
                // A sound file holds -1 to 1: what is over that stays in the rest.
                *sample = if in_it { sample.clamp(-1.0, 1.0) } else { 0.0 };
            }
            take(&mut other, &part);
            part
        });
        Self {
            drums,
            bass,
            vocals,
            other,
        }
    }
}

fn in_it(part: &Stereo, song: &Stereo) -> bool {
    energy(part) > energy(song) * 10f64.powf(NOT_IN_IT_DB / 10.0)
}

fn energy(sound: &Stereo) -> f64 {
    let samples = sound.iter().flatten();
    samples.map(|s| f64::from(*s) * f64::from(*s)).sum()
}

/// Takes `part` out of `song`.
fn take(song: &mut Stereo, part: &Stereo) {
    for (song, part) in song.iter_mut().zip(part) {
        song.iter_mut().zip(part).for_each(|(s, p)| *s -= p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trace_of_a_part_is_silence_and_stays_in_the_rest() {
        let steady = |level: f32| -> Stereo { [vec![level; 100], vec![-level; 100]] };
        let parts = SongParts::new(&steady(0.9), steady(1.2), steady(0.1), steady(0.004));
        assert_eq!(parts.vocals, steady(0.0), "47 dB under the song");
        assert_eq!(parts.bass, steady(0.1));
        assert_eq!(parts.drums, steady(1.0), "a file holds no more");
        assert!((parts.other[0][0] - (0.9 - 1.0 - 0.1)).abs() < 1e-6);
    }
}
