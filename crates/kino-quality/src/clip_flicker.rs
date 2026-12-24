//! Where a film clip may flash by itself. The file is read once, so what is kept says only where
//! to look: `check` then measures the scene's own pictures there.
//!
//! In a film a clip can play up to 16 times faster than in its file, and what blinks slowly there
//! flashes then. So the places are kept for several speeds.

use kino_anim::{media_frame_state, resolve_playback};
use serde::{Deserialize, Serialize};

use crate::check_view::{CheckView, ViewItem};
use crate::flashing::{LightTurns, RedTurns, light_of, linear};
use crate::pixels::MAX_FLASHES;
use crate::types::{CheckContext, Finding, Severity};

/// Turns of one part inside a second of the film that make a place worth a look: three flashes.
/// The rule refuses four, but it measures larger pictures.
const OFTEN: usize = 6;
/// Parts that turn the same way together, and how many seconds of the film that may take.
const TOGETHER: u32 = 3;
const AT_ONCE: f64 = 0.1;
/// The speeds the places are kept for: a clip in between reads those of the next one up.
const SPEEDS: [f64; 5] = [1.0, 2.0, 4.0, 8.0, 16.0];

/// The places at which a clip turns often between light and dark, or to a strong red and back.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ClipFlicker {
    pub version: u32,
    /// For each speed of [`SPEEDS`], stretches of the file in seconds, in order.
    pub(crate) places: [Vec<[f64; 2]>; SPEEDS.len()],
}

impl ClipFlicker {
    /// What a scan looks for: a clip scanned by an older version is scanned once more.
    pub const VERSION: u32 = 1;

    /// Whether the file turns often around `second` when it plays `speed` times as fast.
    pub fn turns_often(&self, second: f64, speed: f64) -> bool {
        let at = SPEEDS.iter().position(|kept| speed <= kept + 0.01);
        let places = &self.places[at.unwrap_or(SPEEDS.len() - 1)];
        let next = places.partition_point(|[from, _]| *from <= second + 1e-3);
        next.checked_sub(1)
            .is_some_and(|last| second <= places[last][1] + 1e-3)
    }
}

/// A clip on screen that nobody has read, once a file however many shots it is cut into.
pub(crate) struct UnreadClip<'a> {
    pub item: &'a ViewItem,
    pub why: Unread,
    pub shots: usize,
    /// The second at which the first of them shows.
    pub first: f64,
}

/// Why nobody knows where a clip flashes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Unread {
    /// The next check reads it.
    NotYet,
    TooLong,
    TooLarge,
    Broken,
}

impl UnreadClip<'_> {
    pub(crate) fn told(&self) -> Finding {
        let clip = &self.item.name;
        let why = match self.why {
            Unread::NotYet => {
                let told = format!(
                    "I didn't check for flashing in the clip \"{clip}\", because I ran out of time. The next check will do it."
                );
                return Finding::new("flashing", Severity::Info, told);
            }
            Unread::TooLong => "it's too long",
            Unread::TooLarge => "it's larger than 1080p",
            Unread::Broken => "I couldn't read the file",
        };
        let mut place = format!("the clip \"{clip}\", because {why}");
        if self.shots > 1 {
            let first = self.first as u64;
            let (minute, second) = (first / 60, first % 60);
            let shots = self.shots;
            place += &format!(". You use it in {shots} shots, first at {minute}:{second:02}");
        }
        not_checked(&place, "it")
    }
}

/// The finding for a place nobody looked at; `what` is that place in the next sentence.
pub(crate) fn not_checked(place: &str, what: &str) -> Finding {
    let told = format!(
        "I didn't check for flashing in {place}. Watch {what} yourself, because more than 3 flashes a second can set off a seizure."
    );
    Finding::new("flashing", Severity::Info, told)
}

/// Reads a clip's small pictures one after another.
pub struct FlickerScan {
    parts: Vec<Part>,
    frames: u32,
}

/// One part of the picture: its light, its red, and the pictures at which each turned, with
/// `true` for brighter or to red.
#[derive(Clone, Default)]
struct Part {
    light: LightTurns,
    red: RedTurns,
    turned: [Vec<(u32, bool)>; 2],
}

impl Default for FlickerScan {
    fn default() -> Self {
        let parts = Self::WIDTH / Self::PART.0 * (Self::HEIGHT / Self::PART.1);
        Self {
            parts: vec![Part::default(); parts],
            frames: 0,
        }
    }
}

impl FlickerScan {
    /// The size of the pictures it reads, whatever the clip's own shape.
    pub const WIDTH: usize = 96;
    pub const HEIGHT: usize = 54;
    /// Pixels in one part.
    const PART: (usize, usize) = (6, 3);

    /// The next picture, [`Self::WIDTH`] x [`Self::HEIGHT`], three bytes a pixel.
    pub fn push(&mut self, rgb: &[u8]) {
        let linear = linear();
        let (wide, high) = Self::PART;
        let across = Self::WIDTH / wide;
        let mut sums = vec![[0.0_f64; 3]; self.parts.len()];
        for (at, pixel) in rgb.as_chunks::<3>().0.iter().enumerate() {
            let (x, y) = (at % Self::WIDTH, at / Self::WIDTH);
            let Some(sum) = sums.get_mut(y / high * across + x / wide) else {
                break;
            };
            for (one, level) in sum.iter_mut().zip(pixel) {
                *one += f64::from(linear[*level as usize]);
            }
        }
        for (part, sum) in self.parts.iter_mut().zip(sums) {
            let color = sum.map(|one| one / (wide * high) as f64);
            let turned = [part.light.step(light_of(color)), part.red.step(color)];
            for (all, now) in part.turned.iter_mut().zip(turned) {
                all.extend(now.map(|way| (self.frames, way)));
            }
        }
        self.frames += 1;
    }

    /// The places of the whole clip. `times` has the second of each picture.
    pub fn finish(self, times: &[f64]) -> ClipFlicker {
        ClipFlicker {
            version: ClipFlicker::VERSION,
            places: SPEEDS.map(|speed| self.places(times, speed)),
        }
    }

    /// The places for one speed: where enough parts that turn often turn the same way at once.
    fn places(&self, times: &[f64], speed: f64) -> Vec<[f64; 2]> {
        // How many such parts turn at each picture: darker, brighter, from red and to it.
        let mut parts = vec![[0_u32; 4]; times.len()];
        for part in &self.parts {
            for (kind, turned) in part.turned.iter().enumerate() {
                let known = turned.partition_point(|(frame, _)| (*frame as usize) < times.len());
                let turned = &turned[..known];
                let time = |at: usize| times[turned[at].0 as usize];
                let mut often = vec![false; known];
                for last in OFTEN - 1..known {
                    let first = last + 1 - OFTEN;
                    if time(last) - time(first) <= speed {
                        often[first..=last].fill(true);
                    }
                }
                for ((frame, way), _) in turned.iter().zip(often).filter(|(_, often)| *often) {
                    parts[*frame as usize][kind * 2 + usize::from(*way)] += 1;
                }
            }
        }
        let mut places: Vec<[f64; 2]> = Vec::new();
        let (mut near, mut first) = ([0_u32; 4], 0);
        for (frame, now) in parts.iter().enumerate() {
            (0..4).for_each(|k| near[k] += now[k]);
            while first + 1 < frame && times[frame] - times[first] > AT_ONCE * speed {
                (0..4).for_each(|k| near[k] -= parts[first][k]);
                first += 1;
            }
            if !(0..4).any(|k| now[k] > 0 && near[k] >= TOGETHER) {
                continue;
            }
            let [from, to] = [first, frame].map(|at| (times[at] * 1000.0).round() / 1000.0);
            match places.last_mut() {
                Some(last) if from - last[1] <= speed / 2.0 => last[1] = to,
                _ => places.push([from, to]),
            }
        }
        places
    }
}

/// The stretches of samples in which a clip on screen passes a place of its file that turns often
/// at the speed it plays there.
pub(crate) fn clip_windows(
    view: &CheckView,
    ctx: &CheckContext<'_>,
    item: &ViewItem,
    shown: &[f64],
) -> Vec<(usize, usize)> {
    let flicker = item.src.as_ref().and_then(|src| ctx.clip_flicker.get(src));
    let (Some(flicker), Some(layer)) = (flicker, view.layer_of(&item.id)) else {
        return Vec::new();
    };
    let played = |time: &f64| {
        let state = media_frame_state(layer, resolve_playback(layer, *time).time);
        state.playing.then_some(state.source_time)
    };
    let at: Vec<Option<f64>> = view.times.iter().map(played).collect();
    let around = (view.fps / 4.0).ceil() as usize;
    let often = |idx: &usize| {
        let Some(second) = at[*idx].filter(|_| shown[*idx] > 0.0) else {
            return false;
        };
        // Over half a second, as a clip can hold each picture for a while.
        let near = &at[idx.saturating_sub(around)..(idx + around + 1).min(at.len())];
        let steps: Vec<f64> = (near.windows(2))
            .filter_map(|two| Some((two[1]? - two[0]?).abs()))
            .collect();
        let speed = steps.iter().sum::<f64>() / steps.len().max(1) as f64 * view.fps;
        speed > 0.0 && flicker.turns_often(second, speed)
    };
    let often: Vec<usize> = (0..at.len()).filter(often).collect();
    let runs = often.chunk_by(|a, b| b - a == 1);
    runs.filter(|run| run.len() > 2 * MAX_FLASHES)
        .map(|run| {
            let last = run[run.len() - 1];
            (run[0].saturating_sub(1), (last + 1).min(at.len() - 1))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 6 s at 24 pictures a second, each pixel's color from `color(picture, x, y)`: whether it
    /// turns often at 3 s, played at each of the speeds.
    fn read(color: impl Fn(usize, usize, usize) -> [u8; 3]) -> [bool; 5] {
        let mut scan = FlickerScan::default();
        for frame in 0..144 {
            let pixels = FlickerScan::WIDTH * FlickerScan::HEIGHT;
            let place = |at: usize| (at % FlickerScan::WIDTH, at / FlickerScan::WIDTH);
            let picture: Vec<u8> = (0..pixels)
                .map(place)
                .flat_map(|(x, y)| color(frame, x, y))
                .collect();
            scan.push(&picture);
        }
        let found = scan.finish(&(0..144).map(|f| f as f64 / 24.0).collect::<Vec<_>>());
        SPEEDS.map(|speed| found.turns_often(3.0, speed))
    }

    #[test]
    fn a_clip_that_flashes_is_told_from_one_that_moves() {
        let blink =
            |every: usize| read(move |frame, _, _| [u8::from(frame / every % 2 == 1) * 200; 3]);
        assert_eq!(blink(3), [true; 5]);
        // One flash a second in the file is four in a film that plays it four times as fast.
        assert_eq!(blink(12), [false, false, true, true, true]);
        // Red against a gray just as bright, in a small corner.
        let red = read(|frame, x, y| match frame / 3 % 2 {
            1 if x < 18 && y < 6 => [255, 0, 0],
            _ => [127; 3],
        });
        assert_eq!(red, [true; 5]);
        // Stripes that slide past.
        let stripes = read(|frame, x, _| [u8::from((x + frame) / 3 % 2 == 1) * 200; 3]);
        assert_eq!(stripes, [false; 5]);
    }
}
