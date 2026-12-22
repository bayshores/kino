//! The material of kino's buttons: a dark glass capsule with the light held in its rim.
//!
//! In one frame:
//! 1. `Glass` holds what never changes for one size: how deep each pixel lies under the rim and
//!    which part of the light it catches. It is worked out once per size and kept.
//! 2. `Look` says how strong the light is, where the pointer is and how far a press has spread.
//! 3. `picture` mixes the two into one small picture. A resting button keeps its picture; one
//!    that moves makes a new one per frame and gives the last one back.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{App, Bounds, Corners, Hsla, Pixels, RenderImage, Window};

/// Most pictures kept at once (about 90 KB each); the one unused longest goes first.
const PICTURES_MAX: usize = 96;
/// Most sizes kept worked out (about 160 KB each).
const GLASS_MAX: usize = 24;
/// Steps a light's strength and place are rounded to, so equal looks share one picture.
const STEPS: f32 = 120.0;
/// Pictures that wait before they are given back: more than one frame can take out of use.
const LEAVING_MAX: usize = 24;
/// Where the light rests along the button before the pointer comes.
pub(crate) const HOME: f32 = 0.72;

/// How a button looks in one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Look {
    pub color: Hsla,
    /// 0 = only a faint rim, 1 = fully lit.
    pub light: f32,
    /// Where the light gathers, as a fraction of the width.
    pub middle: f32,
    /// The press: where it hit (fractions) and how far it has spread, 0 to 1. 1 = over.
    pub press: ([f32; 2], f32),
    pub dark: bool,
    /// How much of the glass itself shows: 0 for a button in a group that rests.
    pub body: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Key {
    size: [u32; 3],
    color: u32,
    light: u16,
    middle: u16,
    press: [u16; 3],
    dark: bool,
    body: u16,
}

impl Look {
    fn key(&self, size: [u32; 3]) -> Key {
        let step = |v: f32| (v.clamp(0.0, 1.0) * STEPS).round() as u16;
        let c = self.color.to_rgb();
        let color = [c.r, c.g, c.b].iter().fold(0, |key, part| {
            key << 8 | ((part.clamp(0.0, 1.0) * 63.0).round() as u32 * 255 / 63)
        });
        let ([x, y], spread) = self.press;
        let press = if spread >= 1.0 {
            [0, 0, STEPS as u16]
        } else {
            [step(x), step(y), step(spread)]
        };
        Key {
            size,
            color,
            light: step(self.light),
            middle: step(self.middle),
            press,
            dark: self.dark,
            body: step(self.body),
        }
    }
}

/// One pixel of the glass, each part 0 to 255.
#[derive(Clone, Copy, Default)]
struct Spot {
    /// How much of the pixel the button covers.
    cover: u8,
    /// Light bent into the rim, stronger low down.
    bend: u8,
    /// The bright thread just inside the rim, low down.
    thread: u8,
    /// Its faint answer at the top.
    top: u8,
    /// The rim's own hairline, low and high.
    rim_low: u8,
    rim: u8,
}

struct Glass {
    size: [u32; 3],
    spots: Vec<Spot>,
}

fn smooth(from: f32, to: f32, x: f32) -> f32 {
    let t = ((x - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn bell(x: f32) -> f32 {
    (-x * x).exp()
}

impl Glass {
    /// `size`: width, height and corner radius in device pixels; `scale` device pixels per point.
    fn new(size: [u32; 3], scale: f32) -> Self {
        let [w, h, radius] = size.map(|v| v as f32 / scale);
        let mut spots = Vec::with_capacity((size[0] * size[1]) as usize);
        for row in 0..size[1] {
            for column in 0..size[0] {
                let (x, y) = ((column as f32 + 0.5) / scale, (row as f32 + 0.5) / scale);
                let across = (x - w / 2.0).abs() - (w / 2.0 - radius);
                let down = (y - h / 2.0).abs() - (h / 2.0 - radius);
                // Distance to the button's edge: below 0 inside.
                let edge =
                    across.max(0.0).hypot(down.max(0.0)) + across.max(down).min(0.0) - radius;
                let (depth, low) = ((-edge).max(0.0), y / h);
                let part = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
                let rim = bell((edge + 0.6) / 0.6);
                spots.push(Spot {
                    cover: part(0.5 - edge * scale),
                    bend: part((-depth / (h * 0.15)).exp() * (0.22 + 0.78 * smooth(0.0, 1.0, low))),
                    thread: part(bell((depth - 3.2) / 1.1) * smooth(0.35, 1.0, low)),
                    top: part(bell((depth - 2.2) / 1.0) * (1.0 - smooth(0.1, 0.6, low))),
                    rim_low: part(rim * smooth(0.1, 1.0, low)),
                    rim: part(rim * (1.0 - low * 0.6)),
                });
            }
        }
        Self { size, spots }
    }
}

/// The picture of `look` on `glass`: blue, green, red and opacity, one byte each.
fn pixels(glass: &Glass, look: &Look) -> Vec<u8> {
    let [w, h, _] = glass.size;
    let (wide, high) = (w as f32, h as f32);
    let c = look.color.to_rgb();
    let color = [c.b, c.g, c.r];
    let (ground, hot, floor) = if look.dark {
        ([0.047, 0.031, 0.020], color.map(|v| v * 0.42 + 0.58), 0.80)
    } else {
        ([1.0, 1.0, 1.0], color.map(|v| v * 0.86), 0.72)
    };
    let k = look.light.clamp(0.0, 1.0);
    let ([press_x, press_y], spread) = look.press;
    let pressed = spread < 1.0;
    // Per column: the light that gathers at `middle`, and its answer on the other side.
    let columns: Vec<[f32; 3]> = (0..w)
        .map(|x| {
            let x = (x as f32 + 0.5) / wide;
            [
                bell((x - look.middle) / 0.33),
                bell((x - (1.0 - look.middle)) / 0.26),
                bell((x - look.middle) / 0.42),
            ]
        })
        .collect();
    let mut out = Vec::with_capacity(glass.spots.len() * 4);
    for (at, spot) in glass.spots.iter().enumerate() {
        if spot.cover == 0 {
            out.extend_from_slice(&[0; 4]);
            continue;
        }
        let (column, row) = (at % w as usize, at / w as usize);
        let [near, across, wash] = columns[column];
        let part = |v: u8| f32::from(v) / 255.0;
        let low = (row as f32 + 0.5) / high;
        let mut tint = part(spot.bend) * (0.16 + 0.20 * k + near * (0.12 + 1.0 * k))
            + wash * low * k * k * 0.34;
        let mut glint = part(spot.thread) * near * (0.06 + 0.94 * k)
            + part(spot.top) * across * (0.10 + 0.22 * k)
            + part(spot.rim) * (0.10 + 0.14 * k)
            + part(spot.rim_low) * near * (0.18 + 0.70 * k);
        if pressed {
            // A soft wave of light runs out from where the press hit.
            let far = ((column as f32 - press_x * wide) / high)
                .hypot((row as f32 - press_y * high) / high);
            let reach = spread * (wide / high) * 1.15;
            let wave = bell((far - reach) / (0.30 + 0.35 * spread)) * (1.0 - spread).powi(2);
            tint += wave * 0.75;
            glint += wave * 0.16 + wave * part(spot.rim) * 0.7;
        }
        let (tint, glint) = (tint.min(1.0), glint.min(1.0));
        // Half a level of fixed grain hides the steps of 8-bit color.
        let grain = (column as u32).wrapping_mul(0x9e37) ^ (row as u32).wrapping_mul(0x79b9);
        let grain = ((grain.wrapping_mul(0x5bd1) >> 8) & 0xff) as f32 / 255.0;
        for channel in 0..3 {
            let v = ground[channel] + (color[channel] - ground[channel]) * tint;
            let v = v + (hot[channel] - v) * glint;
            out.push((v * 254.0 + grain) as u8);
        }
        let body = look.body + (1.0 - look.body) * tint.max(glint);
        let solid = floor + (1.0 - floor) * tint.max(glint);
        out.push((part(spot.cover) * body * solid * 255.0).round() as u8);
    }
    out
}

#[derive(Default)]
struct Kept {
    glasses: Vec<Rc<Glass>>,
    /// The last used stands at the end.
    pictures: Vec<(Key, Arc<RenderImage>)>,
    /// Out of use, but another button may have drawn it this frame: given back a little later.
    leaving: Vec<Arc<RenderImage>>,
}

thread_local! {
    static KEPT: RefCell<Kept> = RefCell::default();
}

/// Moves the entry `found` picks to the end and returns it, or makes and adds a new one.
fn picture(size: [u32; 3], scale: f32, look: &Look) -> Option<(Key, Arc<RenderImage>)> {
    let key = look.key(size);
    KEPT.with(|kept| {
        let mut kept = kept.borrow_mut();
        if let Some(at) = kept.pictures.iter().position(|(k, _)| *k == key) {
            let entry = kept.pictures.remove(at);
            kept.pictures.push(entry.clone());
            return Some(entry);
        }
        let glass = match kept.glasses.iter().position(|glass| glass.size == size) {
            Some(at) => kept.glasses.remove(at),
            None => Rc::new(Glass::new(size, scale)),
        };
        if kept.glasses.len() >= GLASS_MAX {
            kept.glasses.remove(0);
        }
        kept.glasses.push(glass.clone());
        let image = crate::shell::bgra_to_render_image(size[0], size[1], pixels(&glass, look))?;
        kept.pictures.push((key, image.clone()));
        Some((key, image))
    })
}

/// The moving picture a button drew last, to give back once the next one is there.
#[derive(Default)]
pub(crate) struct Passing(Option<Key>);

/// Paints `look` over `bounds` with corners of `radius`. `moving` is true while the light is on
/// its way: such a picture is only used once.
pub(crate) fn paint(
    look: &Look,
    bounds: Bounds<Pixels>,
    radius: f32,
    moving: bool,
    passing: &mut Passing,
    window: &mut Window,
    cx: &mut App,
) {
    let scale = window.scale_factor();
    let device = |v: f32| (v * scale).round().max(0.0) as u32;
    let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let size = [
        device(w),
        device(h),
        device(radius.min(h / 2.0).min(w / 2.0)),
    ];
    if size[0] < 2 || size[1] < 2 || (look.body <= 0.004 && look.light <= 0.004) {
        return;
    }
    let Some((key, image)) = picture(size, scale, look) else {
        return;
    };
    let last = passing.0.take().filter(|last| *last != key);
    let gone = KEPT.with(|kept| {
        let Kept {
            pictures, leaving, ..
        } = &mut *kept.borrow_mut();
        if let Some(at) = last.and_then(|last| pictures.iter().position(|(k, _)| *k == last)) {
            leaving.push(pictures.remove(at).1);
        }
        while pictures.len() > PICTURES_MAX {
            leaving.push(pictures.remove(0).1);
        }
        let over = leaving.len().saturating_sub(LEAVING_MAX);
        leaving.drain(..over).collect::<Vec<_>>()
    });
    for image in gone {
        cx.drop_image(image, Some(window));
    }
    if moving {
        passing.0 = Some(key);
    }
    let _ = window.paint_image(bounds, bounds, Corners::default(), image, 0, false);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::hex;

    fn look() -> Look {
        Look {
            color: hex(0x2ec4a8),
            light: 0.0,
            middle: HOME,
            press: ([0.5, 0.5], 1.0),
            dark: true,
            body: 1.0,
        }
    }

    #[test]
    fn the_light_gathers_under_the_pointer_and_a_press_runs_outward() {
        let glass = Glass::new([224, 88, 44], 2.0);
        let green = |look: &Look, x: usize, y: usize| pixels(&glass, look)[(y * 224 + x) * 4 + 1];
        let left = Look {
            light: 1.0,
            middle: 0.25,
            ..look()
        };
        assert!(green(&left, 56, 82) > green(&left, 190, 82).saturating_add(40));
        assert!(green(&left, 56, 82) > green(&look(), 56, 82).saturating_add(60));
        // Clear outside the round corner, dark glass in the middle.
        assert_eq!(pixels(&glass, &look())[3], 0);
        assert!(green(&look(), 112, 44) < 30);
        let press = |spread| Look {
            press: ([0.5, 0.5], spread),
            ..look()
        };
        assert!(green(&press(0.05), 112, 44) > green(&press(0.6), 112, 44));
        assert!(green(&press(0.45), 180, 44) > green(&look(), 180, 44));
    }

    #[test]
    fn looks_that_nobody_can_tell_apart_share_a_picture() {
        let size = [224, 88, 44];
        let near = Look {
            light: 0.001,
            ..look()
        };
        assert_eq!(look().key(size), near.key(size));
        assert_ne!(
            look().key(size),
            Look {
                light: 0.5,
                ..look()
            }
            .key(size)
        );
    }
}
