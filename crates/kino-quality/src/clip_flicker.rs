//! Where a film clip may flash by itself. The file is read once, when it is imported, so what is
//! kept says only where to look: `check` then measures the scene's own pictures there.
//!
//! It keeps more than the rule refuses, because on screen a clip can be larger and faster than its
//! file: parts smaller than the rule's, and two flashes a second in place of more than three.

use crate::flashing::{LightTurns, RedTurns, light_of, linear};

/// Turns of one part inside a second that are kept: two flashes.
const OFTEN: usize = 4;
/// Parts that turn the same way together, within two pictures.
const TOGETHER: usize = 3;

/// Reads a clip's small pictures one after another.
pub struct ClipFlicker {
    parts: Vec<Part>,
    frames: usize,
}

/// One part of the picture: its light, its red, and the pictures at which each turned, with
/// `true` for brighter or to red.
#[derive(Clone, Default)]
struct Part {
    light: LightTurns,
    red: RedTurns,
    turned: [Vec<(u32, bool)>; 2],
}

impl Default for ClipFlicker {
    fn default() -> Self {
        let parts = Self::WIDTH / Self::PART.0 * (Self::HEIGHT / Self::PART.1);
        Self {
            parts: vec![Part::default(); parts],
            frames: 0,
        }
    }
}

impl ClipFlicker {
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
        let frame = self.frames as u32;
        for (part, sum) in self.parts.iter_mut().zip(sums) {
            let color = sum.map(|one| one / (wide * high) as f64);
            let turned = [part.light.step(light_of(color)), part.red.step(color)];
            for (all, now) in part.turned.iter_mut().zip(turned) {
                all.extend(now.map(|way| (frame, way)));
            }
        }
        self.frames += 1;
    }

    /// The seconds at which the clip turns often, in order. `times` has the second of each picture.
    pub fn finish(self, times: &[f64]) -> Vec<f64> {
        let time = |frame: u32| times.get(frame as usize).copied().unwrap_or(f64::INFINITY);
        // How many parts turned at each picture: darker, brighter, from red and to it.
        let mut parts = vec![[0_u16; 4]; self.frames];
        for part in &self.parts {
            for (kind, turned) in part.turned.iter().enumerate() {
                let mut often = vec![false; turned.len()];
                for from in 0..turned.len().saturating_sub(OFTEN - 1) {
                    let run = from..from + OFTEN;
                    if time(turned[run.end - 1].0) - time(turned[from].0) <= 1.0 {
                        often[run].fill(true);
                    }
                }
                for ((frame, way), _) in turned.iter().zip(often).filter(|(_, often)| *often) {
                    parts[*frame as usize][kind * 2 + usize::from(*way)] += 1;
                }
            }
        }
        let together = |frame: usize| {
            let before = frame.checked_sub(1).map_or([0; 4], |last| parts[last]);
            (parts[frame].iter().zip(before))
                .any(|(now, before)| *now > 0 && usize::from(now + before) >= TOGETHER)
        };
        (0..self.frames)
            .filter(|&frame| together(frame))
            .filter_map(|frame| times.get(frame))
            .map(|second| (second * 1000.0).round() / 1000.0)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 3 s at 24 pictures a second, each pixel's color from `color(picture, x, y)`.
    fn read(color: impl Fn(usize, usize, usize) -> [u8; 3]) -> Vec<f64> {
        let mut flicker = ClipFlicker::default();
        for frame in 0..72 {
            let pixels = ClipFlicker::WIDTH * ClipFlicker::HEIGHT;
            let place = |at: usize| (at % ClipFlicker::WIDTH, at / ClipFlicker::WIDTH);
            let picture: Vec<u8> = (0..pixels)
                .map(place)
                .flat_map(|(x, y)| color(frame, x, y))
                .collect();
            flicker.push(&picture);
        }
        flicker.finish(&(0..72).map(|frame| frame as f64 / 24.0).collect::<Vec<_>>())
    }

    #[test]
    fn a_clip_that_flashes_is_told_from_one_that_moves() {
        let on = |frame: usize| frame / 3 % 2 == 1;
        let strobe = read(|frame, _, _| [u8::from(on(frame)) * 200; 3]);
        assert_eq!((strobe.len(), strobe[0]), (23, 0.125));
        // Red against a gray just as bright, in a small corner.
        let red = read(|frame, x, y| match on(frame) {
            true if x < 18 && y < 6 => [255, 0, 0],
            _ => [127; 3],
        });
        assert_eq!(red.len(), 23);
        // One flash a second, and stripes that slide past.
        let slow = read(|frame, _, _| [u8::from(frame / 12 % 2 == 1) * 200; 3]);
        assert!(slow.is_empty(), "{slow:?}");
        let stripes = read(|frame, x, _| [u8::from((x + frame) / 3 % 2 == 1) * 200; 3]);
        assert!(stripes.is_empty(), "{stripes:?}");
    }
}
