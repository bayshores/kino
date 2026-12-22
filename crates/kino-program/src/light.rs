//! The `//!` lines that light, focus and blur a program that draws in 3D.

use std::str::SplitWhitespace;

use crate::ProgramError;
use crate::header::{Header, decimal, whole};

/// Where the light comes from when a program does not say: above, a little left, in front.
const USUAL_SUN: [f32; 3] = [-0.45, -0.75, 1.0];
/// The flattest light, as a share of its length: below it every shadow leaves the scene.
const FLATTEST: f32 = 0.15;
/// How far from the layer's middle the place in focus can be.
const FAR: f32 = 100_000.0;

/// The most moments of an open shutter `paint` is drawn at.
const MAX_LOOKS: u32 = 32;

pub(crate) const LINES: &str = "sun <x> <y> <z> · shadow <0..1> [softness 0..1] · \
                                ball [roughness 0..1] · focus <z> <strength 0..1> · shutter <share of a frame 0..1, or degrees> [looks 2..32]";

/// Light, focus and shutter of dots and surfaces; nothing is on until a line asks for it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Light {
    /// Toward the light, in scene units: x right, y down, z toward the viewer.
    pub sun: Option<[f32; 3]>,
    /// How dark a shadow is, and how fast its edge softens with height.
    pub shadow: f32,
    pub soft: f32,
    /// Round dots are balls, this rough.
    pub ball: Option<f32>,
    /// The z in focus, and how strongly the rest blurs.
    pub focus: Option<[f32; 2]>,
    /// How long the shutter is open, in degrees of one frame.
    pub shutter: f32,
    /// How many moments of the open shutter `paint` is drawn at.
    pub looks: u32,
}

impl Default for Light {
    fn default() -> Self {
        Self {
            sun: None,
            shadow: 0.0,
            soft: 0.3,
            ball: None,
            focus: None,
            shutter: 0.0,
            looks: 12,
        }
    }
}

impl Light {
    /// Whether dots and surfaces are lit by the sun.
    pub fn lit(&self) -> bool {
        self.sun.is_some() || self.shadow > 0.0 || self.ball.is_some()
    }

    /// Whether any of these lines asks for the longer way of drawing.
    pub fn any(&self) -> bool {
        self.lit() || self.focus.is_some() || self.shutter > 0.0
    }

    /// The direction toward the light, one long.
    pub fn toward(&self) -> [f32; 3] {
        let sun = self.sun.unwrap_or(USUAL_SUN);
        sun.map(|part| part / length(sun))
    }

    /// Reads the line that starts with `word`; false when it is not one of these.
    pub(crate) fn read(
        &mut self,
        line: u32,
        word: &str,
        words: &mut SplitWhitespace<'_>,
    ) -> Result<bool, ProgramError> {
        match word {
            "sun" => {
                let mut part = || decimal(line, "sun", words.next(), -1e4, 1e4);
                let sun = [part()?, part()?, part()?];
                if length(sun) < 1e-3 || sun[2] < FLATTEST * length(sun) {
                    return Err(ProgramError::at(
                        line,
                        format!(
                            "`sun` points from the layer to the light, which is in front of it: give z at least {FLATTEST} of its length, as in `//! sun -0.5 -0.8 1`"
                        ),
                    ));
                }
                self.sun = Some(sun);
            }
            "shadow" => {
                self.shadow = decimal(line, "shadow", words.next(), 0.0, 1.0)?;
                if let Some(soft) = words.next() {
                    self.soft = decimal(line, "shadow", Some(soft), 0.0, 1.0)?;
                }
            }
            "ball" => {
                self.ball = Some(match words.next() {
                    None => 0.4,
                    rough => decimal(line, "ball", rough, 0.0, 1.0)?,
                });
            }
            "focus" => {
                let z = decimal(line, "focus", words.next(), -FAR, FAR)?;
                self.focus = Some([z, decimal(line, "focus", words.next(), 0.0, 1.0)?]);
            }
            "shutter" => {
                let open = decimal(line, "shutter", words.next(), 0.0, 360.0)?;
                // Up to 1 it is a share of the frame.
                self.shutter = if open <= 1.0 { open * 360.0 } else { open };
                if let Some(looks) = words.next() {
                    self.looks = whole(line, "shutter", Some(looks), 2, MAX_LOOKS)?;
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Refuses lines that would do nothing in this program.
    pub(crate) fn check(header: &Header, dots: bool, bend: bool) -> Result<(), ProgramError> {
        let light = &header.light;
        if light.any() && !(dots || bend) {
            return Err(ProgramError::new(
                "`//! sun`, `shadow`, `ball` and `focus` work on dots and surfaces: write `scatter`, `fly` or `bend`",
            ));
        }
        if light.ball.is_some() && (bend || header.units.is_some()) {
            return Err(ProgramError::new(
                "`//! ball` rounds the dots of `//! dots <n>`; letters and surfaces stay flat: take the line out",
            ));
        }
        Ok(())
    }
}

fn length(v: [f32; 3]) -> f32 {
    v.iter().map(|part| part * part).sum::<f32>().sqrt()
}
