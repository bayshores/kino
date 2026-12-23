//! What a sound does over time, for pictures that follow it. [`MusicCurves`] is one file measured
//! once: the level of eight bands 60 times a second, and its onsets. [`SceneMusic`] is what a
//! scene plays: its files' curves placed, faded and mixed the way [`crate::AudioMixer`] plays
//! them, then scaled to the scene's own loudest parts, so a quiet song moves a picture as much as
//! a loud one.

use std::f64::consts::PI;
use std::sync::Arc;

use kino_anim::MediaPlaybackRange;
use kino_audio_plan::beats::{Onset, analyze_beats, fft};
use kino_schema::{Layer, Scene};
use serde::{Deserialize, Serialize};

use crate::decode::StereoAudio;
use crate::dsp::{MixerTrack, db_to_linear, sounding_layers};

/// Changes when a measurement would come out differently.
pub const MUSIC_VERSION: u32 = 1;
/// Curve points a second.
pub const MUSIC_RATE: f64 = 60.0;
/// The bands' edges in Hz. Bass is the first two bands, mids the next three, treble the rest.
const EDGES: [f64; 9] = [
    20.0, 60.0, 150.0, 400.0, 1_000.0, 2_500.0, 5_000.0, 8_000.0, 11_025.0,
];
const BASS: usize = 2;
const MIDS: usize = 5;
/// Bands below this one are read from the long window, which tells low notes apart; the rest
/// from the short one, which is quicker.
const LONG_BANDS: usize = 3;
const LONG: usize = 2_048;
const SHORT: usize = 1_024;
/// A window sees half its length ahead; reading this much earlier keeps a hit from showing
/// before it is heard.
const LATE: f64 = 0.01;
/// Levels are kept as tenths of a decibel above this.
const FLOOR_DB: f64 = -96.0;

/// How quickly a level falls after a peak, in seconds: the low bands ring longest.
const FALL: [f64; 3] = [0.14, 0.12, 0.09];
/// How long a hit stays at its top (so every frame rate shows it), and how quickly it falls.
const HIT_HOLD: f64 = 0.034;
const HIT_FALL: f64 = 0.12;
/// A hit is gone after this long.
const HIT_OVER: f64 = 1.0;
/// Onsets weaker than this are not hits.
const HIT_FLOOR: f64 = 0.15;
/// A mix that never gets above this (-60 dB) counts as silent.
const SILENT: f64 = 1e-3;
/// A band is measured against its own loud parts, but never against less than this share of the
/// whole mix: what leaks into an empty band stays near 0.
const BAND_FLOOR_DB: f64 = -44.0;
/// Bends levels so that half as loud to the ear reads about half.
const CURVE: f64 = 0.6;
/// A clip cut this close after an onset or a beat still plays it.
const EARLY: f64 = 0.03;

/// One file's sound over time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MusicCurves {
    pub version: u32,
    /// Seconds measured; 0 when the file has no sound.
    pub seconds: f64,
    /// False when the file goes on after `seconds`.
    pub whole: bool,
    /// Each onset's second and weight (0..1 against the file's strong ones).
    pub onsets: Vec<(f64, f64)>,
    /// One curve a band, in tenths of a decibel above -96 dB.
    pub bands: Vec<Vec<u16>>,
}

impl MusicCurves {
    /// A file without sound.
    pub fn none() -> Self {
        Self {
            version: MUSIC_VERSION,
            seconds: 0.0,
            whole: true,
            onsets: Vec::new(),
            bands: Vec::new(),
        }
    }

    /// Measures mono samples. `onsets` are the file's when they are already known.
    pub fn measure(samples: &[f32], sample_rate: f64, onsets: Option<&[Onset]>) -> Self {
        let found;
        let onsets = match onsets {
            Some(known) => known,
            None => {
                found = analyze_beats(samples, sample_rate).onsets;
                &found
            }
        };
        Self {
            version: MUSIC_VERSION,
            seconds: short(samples.len() as f64 / sample_rate),
            whole: true,
            onsets: onsets
                .iter()
                .map(|o| {
                    let weight = o.weight.unwrap_or(o.strength).clamp(0.0, 1.0);
                    (short(o.time), short(weight))
                })
                .collect(),
            bands: band_levels(samples, sample_rate),
        }
    }

    pub fn is_silent(&self) -> bool {
        self.bands.iter().flatten().all(|&level| level == 0)
    }

    /// The bands' power around `second`, at the loudest of `span` seconds of it.
    fn power(&self, second: f64, span: f64) -> [f64; 8] {
        let mut out = [0.0; 8];
        let last = self.bands.first().map_or(0, Vec::len).saturating_sub(1);
        let at = (second * MUSIC_RATE).clamp(0.0, last as f64);
        let reach = span * MUSIC_RATE / 2.0;
        for (power, curve) in out.iter_mut().zip(&self.bands) {
            let level = if reach > 0.75 {
                let from = (at - reach).max(0.0).round() as usize;
                let to = ((at + reach).round() as usize).min(last);
                curve[from..=to.max(from)]
                    .iter()
                    .copied()
                    .max()
                    .unwrap_or(0) as f64
            } else {
                let i = at.floor() as usize;
                let (a, b) = (f64::from(curve[i]), f64::from(curve[(i + 1).min(last)]));
                a + (b - a) * at.fract()
            };
            *power = if level > 0.0 {
                10.0_f64.powf((level / 10.0 + FLOOR_DB) / 10.0)
            } else {
                0.0
            };
        }
        out
    }

    /// The file's loud parts: the level only one part in twenty is above.
    fn loud_level(&self) -> f64 {
        let frames = self.bands.first().map_or(0, Vec::len);
        let all = (0..frames)
            .map(|i| amplitude(&self.power(i as f64 / MUSIC_RATE, 0.0)))
            .collect::<Vec<_>>();
        loud_part(&all)
    }

    /// All, low, mid and high levels at half the curves' rate, each 0..1 over the 48 dB under
    /// its own peak: the shape `behavior.audio` bakes.
    pub fn four_levels(&self) -> (f64, [Vec<f64>; 4]) {
        const RANGE_DB: f64 = 48.0;
        let frames = self.bands.first().map_or(0, Vec::len);
        let mut out: [Vec<f64>; 4] = Default::default();
        for i in (0..frames).step_by(2) {
            let p = self.power(i as f64 / MUSIC_RATE, 0.0);
            let sum = |bands: &[f64]| bands.iter().sum::<f64>();
            let four = [&p[..], &p[..BASS], &p[BASS..MIDS], &p[MIDS..]].map(sum);
            for (curve, power) in out.iter_mut().zip(four) {
                curve.push(10.0 * power.max(1e-12).log10());
            }
        }
        for curve in &mut out {
            let top = curve.iter().copied().fold(f64::MIN, f64::max);
            for v in curve.iter_mut() {
                *v = if top <= FLOOR_DB {
                    0.0
                } else {
                    ((*v - top + RANGE_DB) / RANGE_DB).clamp(0.0, 1.0)
                };
            }
        }
        (MUSIC_RATE / 2.0, out)
    }
}

/// The level of each band over time. Both windows go through one transform: a real signal in
/// each part of a complex one can be told apart after.
fn band_levels(samples: &[f32], sample_rate: f64) -> Vec<Vec<u16>> {
    let window = |len: usize| -> Vec<f64> {
        (0..len)
            .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / len as f64).cos())
            .collect()
    };
    let (long, short) = (window(LONG), window(SHORT));
    // What makes the bins of a band add up to the band's mean square.
    let scale = |w: &[f64]| 2.0 / (LONG as f64 * w.iter().map(|v| v * v).sum::<f64>());
    let scales = [scale(&long), scale(&short)];
    let bin = |hz: f64| ((hz * LONG as f64 / sample_rate).round() as usize).min(LONG / 2);
    let frames = (samples.len() as f64 / sample_rate * MUSIC_RATE).ceil() as usize;
    let mut out = vec![Vec::new(); 8];
    let (mut re, mut im) = (vec![0.0; LONG], vec![0.0; LONG]);
    let sample = |at: isize| {
        usize::try_from(at)
            .ok()
            .and_then(|at| samples.get(at))
            .map_or(0.0, |s| f64::from(*s))
    };
    for frame in 0..frames {
        let middle = ((frame as f64 / MUSIC_RATE - LATE) * sample_rate).round() as isize;
        for (i, w) in long.iter().enumerate() {
            re[i] = sample(middle - (LONG / 2) as isize + i as isize) * w;
        }
        im.fill(0.0);
        for (i, w) in short.iter().enumerate() {
            im[i] = sample(middle - (SHORT / 2) as isize + i as isize) * w;
        }
        fft(&mut re, &mut im);
        for (band, curve) in out.iter_mut().enumerate() {
            let is_long = band < LONG_BANDS;
            let mut sum = 0.0;
            for k in bin(EDGES[band]).max(1)..bin(EDGES[band + 1]) {
                let (a, b, c, d) = (re[k], im[k], re[LONG - k], im[LONG - k]);
                sum += if is_long {
                    (a + c).powi(2) + (b - d).powi(2)
                } else {
                    (a - c).powi(2) + (b + d).powi(2)
                } / 4.0;
            }
            let db = 10.0 * (sum * scales[usize::from(!is_long)]).max(1e-12).log10();
            curve.push(((db - FLOOR_DB) * 10.0).round().max(0.0) as u16);
        }
    }
    out
}

/// Short enough to read back from its side file exactly as it was measured.
fn short(value: f64) -> f64 {
    (value * 1e4).round() / 1e4
}

fn amplitude(power: &[f64]) -> f64 {
    power.iter().sum::<f64>().sqrt()
}

/// The level one in twenty of the sounding moments is above (0 for silence).
fn loud_part(levels: &[f64]) -> f64 {
    let top = levels.iter().copied().fold(0.0, f64::max);
    let mut heard: Vec<f64> = levels
        .iter()
        .copied()
        .filter(|v| *v > top * db_to_linear(-50.0))
        .collect();
    if heard.is_empty() {
        return 0.0;
    }
    let at = (heard.len() - 1) * 95 / 100;
    *heard.select_nth_unstable_by(at, f64::total_cmp).1
}

/// One beat of a scene: its second and its number, where a bar starts at every fourth.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Beat {
    pub time: f64,
    pub number: i64,
}

/// Numbers beats in order: each gets the next number that keeps its place in the bar (0..4), so
/// a song cut mid-bar still starts its bars on a multiple of 4.
pub fn number_beats(mut beats: Vec<(f64, usize)>) -> Vec<Beat> {
    beats.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<Beat> = Vec::with_capacity(beats.len());
    for (time, place) in beats {
        let next = match out.last() {
            // Two pieces of one song that overlap play the same beat.
            Some(last) if time - last.time < 0.1 => continue,
            Some(last) => last.number + 1,
            None => 0,
        };
        let skip = (place as i64 - next).rem_euclid(4);
        out.push(Beat {
            time,
            number: next + skip,
        });
    }
    out
}

/// The steady beats of a tempo, over `seconds`. The one at `offset` starts a bar.
pub fn steady_beats(bpm: f64, offset: f64, seconds: f64) -> Vec<Beat> {
    if !(bpm.is_finite() && offset.is_finite() && (1.0..=1_000.0).contains(&bpm)) {
        return Vec::new();
    }
    let every = 60.0 / bpm;
    let first = (-offset / every).floor() as i64;
    let last = ((seconds.max(0.0) - offset) / every).ceil() as i64;
    let shift = first.div_euclid(4).min(0) * 4;
    (first..=last)
        .map(|n| Beat {
            time: offset + n as f64 * every,
            number: n - shift,
        })
        .collect()
}

/// The sound at one moment. The same words as a program's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Heard {
    pub bass: f32,
    pub mids: f32,
    pub treble: f32,
    pub loud: f32,
    pub hit: f32,
    pub beat: f32,
    pub bar: f32,
    pub beats: f32,
    pub bands: [f32; 8],
}

/// A layer's track in the mix, for its clock and its gain: the samples are not needed.
struct Placed<'a> {
    track: MixerTrack,
    curves: &'a MusicCurves,
}

impl<'a> Placed<'a> {
    fn new(layer: &Layer, range: MediaPlaybackRange, curves: &'a MusicCurves) -> Self {
        // Silence as long as the file, at 100 samples a second.
        let stand_in = StereoAudio::silence((curves.seconds * 100.0).ceil() as usize, 100);
        let track = MixerTrack::from_layer(layer.clone(), range, Arc::new(stand_in), 48_000);
        Self { track, curves }
    }

    fn start(&self) -> f64 {
        self.track.start_seconds
    }

    /// When the scene plays each of the file's `times`, with the time's place in the list.
    fn when(&self, times: &[f64]) -> Vec<(f64, usize)> {
        const STEP: f64 = 1.0 / MUSIC_RATE;
        let mut out = Vec::new();
        let (start, end) = (self.start(), self.track.end_seconds());
        let mut at = start;
        let clock = self.track.media_clock();
        let mut from = self.track.file_time_at(start, clock.as_ref());
        // A cut right after an onset still plays it.
        let early =
            times.partition_point(|t| *t < from - EARLY)..times.partition_point(|t| *t < from);
        if !self.track.reverse {
            out.extend(early.map(|i| (start, i)));
        }
        while at < end {
            let next = (at + STEP).min(end);
            let to = self.track.file_time_at(next, clock.as_ref());
            let (low, high) = (from.min(to), from.max(to));
            let inside = times.partition_point(|t| *t < low)..times.partition_point(|t| *t < high);
            for i in inside {
                out.push((at + (next - at) * (times[i] - from) / (to - from), i));
            }
            (at, from) = (next, to);
        }
        out
    }
}

/// What a scene plays, ready to be read at any moment.
#[derive(Debug, Clone)]
pub struct SceneMusic {
    /// Eight bands, then bass, mids, treble and loud, all 0..1.
    curves: Vec<[f32; 12]>,
    /// Each hit's second and strength, in order.
    hits: Vec<(f64, f64)>,
    beats: Vec<Beat>,
    /// The usual time between two beats.
    beat_gap: f64,
}

impl SceneMusic {
    /// Mixes the scene. `file` gives the curves behind a layer's `src`.
    pub fn mix(
        scene: &Scene,
        file: impl Fn(&Layer) -> Option<Arc<MusicCurves>>,
        beats: Vec<Beat>,
    ) -> Self {
        let mut gaps: Vec<f64> = beats.windows(2).map(|w| w[1].time - w[0].time).collect();
        gaps.sort_by(f64::total_cmp);
        let mut out = Self {
            curves: Vec::new(),
            hits: Vec::new(),
            beat_gap: gaps.get(gaps.len() / 2).copied().unwrap_or(0.5),
            beats,
        };
        let known: Vec<_> = sounding_layers(scene)
            .into_iter()
            .filter_map(|(layer, ranges)| Some((layer, ranges, file(layer)?)))
            .filter(|(_, _, curves)| !curves.is_silent())
            .collect();
        let tracks: Vec<Placed> = known
            .iter()
            .flat_map(|(layer, ranges, curves)| {
                let place = move |range: &MediaPlaybackRange| Placed::new(layer, *range, curves);
                ranges.iter().map(place)
            })
            .collect();
        if tracks.is_empty() {
            return out;
        }
        let frames = (scene.duration.max(0.0) * MUSIC_RATE).ceil() as usize + 1;
        let mut power = vec![[0.0_f64; 8]; frames];
        for placed in &tracks {
            add_track(&mut power, placed);
        }
        let all: Vec<f64> = power.iter().map(|p| amplitude(p)).collect();
        if all.iter().all(|v| *v < SILENT) {
            return out;
        }
        let loud = loud_part(&all);
        out.curves = scaled(&power, loud);
        for placed in &tracks {
            let times: Vec<f64> = placed.curves.onsets.iter().map(|o| o.0).collect();
            let own = placed.curves.loud_level();
            for (time, i) in placed.when(&times) {
                let gain = placed.track.evaluate_gain(time + EARLY.min(HIT_HOLD));
                let share = (own * gain / loud).min(1.0);
                let strength = (placed.curves.onsets[i].1 * share).sqrt();
                if strength >= HIT_FLOOR {
                    out.hits.push((time, strength));
                }
            }
        }
        out.hits.sort_by(|a, b| a.0.total_cmp(&b.0));
        out
    }

    /// Whether anything can be heard at all.
    pub fn is_silent(&self) -> bool {
        self.curves.is_empty()
    }

    pub fn has_beats(&self) -> bool {
        !self.beats.is_empty()
    }

    /// The sound at `time` seconds into the scene.
    pub fn at(&self, time: f64) -> Heard {
        let mut c = [0.0_f32; 12];
        if let Some(last) = self.curves.len().checked_sub(1) {
            let at = (time * MUSIC_RATE).clamp(0.0, last as f64);
            let i = at.floor() as usize;
            let (a, b) = (&self.curves[i], &self.curves[(i + 1).min(last)]);
            for (k, v) in c.iter_mut().enumerate() {
                *v = a[k] + (b[k] - a[k]) * at.fract() as f32;
            }
        }
        let (beat, bar, beats) = self.beat_at(time);
        let [b0, b1, b2, b3, b4, b5, b6, b7, bass, mids, treble, loud] = c;
        Heard {
            bass,
            mids,
            treble,
            loud,
            hit: self.hit_at(time) as f32,
            beat: beat as f32,
            bar: bar as f32,
            beats: beats as f32,
            bands: [b0, b1, b2, b3, b4, b5, b6, b7],
        }
    }

    fn hit_at(&self, time: f64) -> f64 {
        let time = time + 1e-6;
        let until = self.hits.partition_point(|h| h.0 <= time);
        self.hits[..until]
            .iter()
            .rev()
            .map(|(at, strength)| (time - at, strength))
            .take_while(|(since, _)| *since < HIT_OVER)
            .map(|(since, strength)| strength * (-(since - HIT_HOLD).max(0.0) / HIT_FALL).exp())
            .fold(0.0, f64::max)
    }

    /// The parts of the beat and the bar that have passed, and the beat's number.
    fn beat_at(&self, time: f64) -> (f64, f64, i64) {
        let after = self.beats.partition_point(|b| b.time <= time + 1e-6);
        let Some(now) = after.checked_sub(1).map(|i| self.beats[i]) else {
            return (1.0, 1.0, 0);
        };
        let next = self.beats.get(after).map(|b| b.time - now.time);
        // Where the song pauses, a beat ends when it usually does.
        let long = next
            .filter(|gap| *gap < self.beat_gap * 1.75)
            .unwrap_or(self.beat_gap);
        let beat = ((time - now.time) / long).clamp(0.0, 1.0);
        let place = now.number.rem_euclid(4) as f64;
        (beat, ((place + beat) / 4.0).min(1.0), now.number)
    }
}

/// When the scene plays each of a file's `times` through any layer of that `src`, with the time's
/// place in the list.
pub fn file_times_in_scene(
    scene: &Scene,
    src: &str,
    curves: &MusicCurves,
    times: &[f64],
) -> Vec<(f64, usize)> {
    sounding_layers(scene)
        .into_iter()
        .filter(|(layer, _)| layer.src == src)
        .flat_map(|(layer, ranges)| {
            ranges
                .into_iter()
                .flat_map(move |range| Placed::new(layer, range, curves).when(times))
        })
        .collect()
}

/// Adds what one track plays to the mix's power, band by band.
fn add_track(power: &mut [[f64; 8]], placed: &Placed) {
    let track = &placed.track;
    let clock = track.media_clock();
    let from = (placed.start() * MUSIC_RATE).ceil().max(0.0) as usize;
    for (i, mix) in power.iter_mut().enumerate().skip(from) {
        let time = i as f64 / MUSIC_RATE;
        if time >= track.end_seconds() {
            break;
        }
        let gain = track.evaluate_gain(time);
        if gain <= 0.0 {
            continue;
        }
        let second = track.file_time_at(time, clock.as_ref());
        let moved = (track.file_time_at(time + 1.0 / MUSIC_RATE, clock.as_ref()) - second).abs();
        // One part of the file a step, unless the clip runs faster.
        let span = if moved * MUSIC_RATE > 1.5 { moved } else { 0.0 };
        let own = placed.curves.power(second, span);
        let (low, high) = (track.evaluate_lowpass(time), track.evaluate_highpass(time));
        for (band, (sum, own)) in mix.iter_mut().zip(own).enumerate() {
            let middle = (EDGES[band] * EDGES[band + 1]).sqrt();
            let mut kept = gain * gain;
            if low > 0.0 {
                kept /= 1.0 + (middle / low).powi(4);
            }
            if high > 0.0 {
                kept /= 1.0 + (high / middle).powi(4);
            }
            *sum += own * kept;
        }
    }
}

/// Each band and the four sums, 0..1 against their own loud parts: up at once, down smoothly.
fn scaled(power: &[[f64; 8]], loud: f64) -> Vec<[f32; 12]> {
    let mut out = vec![[0.0_f32; 12]; power.len()];
    for curve in 0..12 {
        let bands = match curve {
            8 => 0..BASS,
            9 => BASS..MIDS,
            10 => MIDS..8,
            11 => 0..8,
            band => band..band + 1,
        };
        let fall = match curve {
            0..=2 | 8 | 11 => FALL[0],
            3 | 4 | 9 => FALL[1],
            _ => FALL[2],
        };
        let keep = (-1.0 / (MUSIC_RATE * fall)).exp();
        let levels: Vec<f64> = power.iter().map(|p| amplitude(&p[bands.clone()])).collect();
        let top = loud_part(&levels).max(loud * db_to_linear(BAND_FLOOR_DB));
        let mut last = 0.0_f64;
        for (row, level) in out.iter_mut().zip(&levels) {
            last = (level / top).min(1.0).powf(CURVE).max(last * keep);
            row[curve] = last as f32;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use kino_schema::{LayerType, create_layer_with_id, create_scene_with_id};

    const RATE: f64 = 22_050.0;

    /// Eight seconds: a click every half second, and a 60 Hz tone in the last four.
    fn song(gain: f32) -> Vec<f32> {
        (0..(8.0 * RATE) as usize)
            .map(|i| {
                let t = i as f64 / RATE;
                let since = t % 0.5;
                let click = (since * 3_000.0 * 2.0 * PI).sin() * (-since * 120.0).exp() * 0.5;
                let tone = (t * 60.0 * 2.0 * PI).sin() * if t >= 4.0 { 0.4 } else { 0.0 };
                (click + tone) as f32 * gain
            })
            .collect()
    }

    fn scene(change: impl Fn(&mut Layer)) -> Scene {
        let mut scene = create_scene_with_id("s");
        scene.duration = 8.0;
        let mut layer = create_layer_with_id(LayerType::Audio, "song");
        layer.src = "song".into();
        layer.media_source_duration = 8.0;
        layer.media_duration = 8.0;
        change(&mut layer);
        scene.layers = vec![layer];
        scene
    }

    fn heard(
        curves: &Arc<MusicCurves>,
        change: impl Fn(&mut Layer),
        beats: Vec<Beat>,
    ) -> SceneMusic {
        SceneMusic::mix(&scene(change), |_| Some(curves.clone()), beats)
    }

    #[test]
    fn bass_hits_and_beats_follow_the_song_at_any_volume() {
        let loud = Arc::new(MusicCurves::measure(&song(1.0), RATE, None));
        let quiet = Arc::new(MusicCurves::measure(&song(0.05), RATE, None));
        for curves in [&loud, &quiet] {
            let music = heard(curves, |_| {}, steady_beats(120.0, 0.0, 8.0));
            let (dry, tone) = (music.at(3.4), music.at(6.4));
            assert!(dry.bass < 0.1 && tone.bass > 0.9, "{dry:?} {tone:?}");
            assert!(tone.treble < 0.3, "the tone is not treble: {tone:?}");
            assert!(
                music.at(2.02).treble > 0.6,
                "the click is: {:?}",
                music.at(2.02)
            );
            assert!(music.at(2.02).hit > 0.6 && music.at(2.45).hit < 0.1);
            let now = music.at(2.75);
            assert!((now.beat - 0.5).abs() < 0.01 && (now.bar - 0.375).abs() < 0.01);
            assert_eq!(now.beats, 5.0);
        }
    }

    #[test]
    fn the_mix_follows_trims_speed_volume_and_mute() {
        let song = Arc::new(MusicCurves::measure(&song(1.0), RATE, None));
        // Cut to its second half, the tone is there from the start.
        let cut = heard(&song, |l| l.media_offset = 4.0, Vec::new());
        assert!(cut.at(0.4).bass > 0.9);
        assert!(cut.at(0.02).hit > 0.6, "a cut on a click still hits");
        // Twice as fast, its clicks are 0.25 s apart and the tone starts at 2 s.
        let fast = heard(&song, |l| l.media_speed = Some(2.0), Vec::new());
        assert!(fast.at(1.8).bass < 0.1 && fast.at(2.6).bass > 0.9);
        assert!(fast.at(0.77).hit > 0.6 && fast.at(1.02).hit > 0.6);
        for quiet in [
            heard(&song, |l| l.volume = 0.0, Vec::new()),
            heard(&song, |l| l.visible = false, Vec::new()),
        ] {
            assert!(quiet.is_silent() && quiet.at(6.0).loud == 0.0 && quiet.at(6.0).beat == 1.0);
        }
    }
}
