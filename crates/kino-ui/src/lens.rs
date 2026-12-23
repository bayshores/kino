//! The material of kino's buttons: a plain pill that turns to black glass as its light comes up. A
//! soft light then lies low inside it, and a thin rim catches it at two corners.
//!
//! In one frame:
//! 1. `Glass` holds what never changes for one size: how much of each pixel the button covers, and
//!    how much of its rim runs through it. It is worked out once per size and kept.
//! 2. `Look` says how strong the light is, where the pointer is and how far a press has spread.
//! 3. `picture` mixes the two into one small picture. A resting button keeps its picture; one
//!    that moves makes a new one per frame and lets go of the last one.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{Bounds, Corners, Hsla, Pixels, RenderImage, Window};

use crate::light_field::smooth;

/// Most pictures kept at once (about 90 KB each); the one unused longest goes first.
const PICTURES_MAX: usize = 96;
/// Most sizes kept worked out (about 160 KB each).
const GLASS_MAX: usize = 24;
/// Steps a light's strength and place are rounded to, so equal looks share one picture.
const STEPS: f32 = 120.0;
/// Where the light rests along the button before the pointer comes.
pub(crate) const HOME: f32 = 0.5;

/// How a button looks in one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Look {
    pub color: Hsla,
    /// The fill of the plain pill, with its opacity.
    pub rest: Hsla,
    /// 0 = the plain pill, 1 = fully lit glass.
    pub light: f32,
    /// Where the light gathers, as a fraction of the width.
    pub middle: f32,
    /// The press: where it hit (fractions) and how far it has spread, 0 to 1. 1 = over.
    pub press: ([f32; 2], f32),
    pub dark: bool,
    /// How much of the plain pill shows: 0 for a button in a group that rests.
    pub body: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Key {
    size: [u32; 3],
    color: u32,
    rest: [u32; 2],
    light: u16,
    middle: u16,
    press: [u16; 3],
    dark: bool,
    body: u16,
}

impl Look {
    fn key(&self, size: [u32; 3]) -> Key {
        let step = |v: f32| (v.clamp(0.0, 1.0) * STEPS).round() as u16;
        let steps_of = |c: gpui::Rgba, steps: f32| {
            [c.r, c.g, c.b].iter().fold(0, |key, part| {
                key << 8 | (part.clamp(0.0, 1.0) * steps).round() as u32
            })
        };
        let rest = self.rest.to_rgb();
        let ([x, y], spread) = self.press;
        let press = if spread >= 1.0 {
            [0, 0, STEPS as u16]
        } else {
            [step(x), step(y), step(spread)]
        };
        Key {
            size,
            color: steps_of(self.color.to_rgb(), 63.0),
            rest: [steps_of(rest, 255.0), (rest.a * 255.0).round() as u32],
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
    /// Light bent into the edge, stronger low down.
    bend: u8,
    /// The rim's own hairline, and how close to its two bright corners it is.
    rim: u8,
    corner: u8,
}

struct Glass {
    size: [u32; 3],
    spots: Vec<Spot>,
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
                // The top right corner and the bottom left one lie toward the light.
                let corner = ((x / w - 0.5) - (low - 0.5)).abs().powf(1.5);
                spots.push(Spot {
                    cover: part(0.5 - edge * scale),
                    bend: part((-depth / (h * 0.15)).exp() * (0.22 + 0.78 * smooth(low))),
                    rim: part(1.0 - ((edge + 0.6).abs() - 0.35).max(0.0) / 0.6),
                    corner: part(corner),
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
    let channels = |c: gpui::Rgba| [c.b, c.g, c.r];
    let color = channels(look.color.to_rgb());
    let rest = look.rest.to_rgb();
    let (plain, plain_solid) = (channels(rest), rest.a * look.body.clamp(0.0, 1.0));
    let k = look.light.clamp(0.0, 1.0);
    // The glass takes the place of the plain pill as the light comes up.
    let glass_solid = smooth(k / 0.5) * 0.94;
    let ground = if look.dark {
        [0.082, 0.063, 0.043]
    } else {
        [1.0, 1.0, 1.0]
    };
    let solid = glass_solid + plain_solid * (1.0 - glass_solid);
    let base: [f32; 3] = std::array::from_fn(|i| {
        let under = plain[i] * plain_solid * (1.0 - glass_solid);
        (ground[i] * glass_solid + under) / solid.max(0.001)
    });
    let pool_most = if look.dark { 0.58 } else { 0.7 } * k.powf(1.1);
    let rim_most = smooth(k / 0.5);
    let ([press_x, press_y], spread) = look.press;
    let pressed = spread < 1.0;
    // Per column: the light that gathers at `middle`.
    let columns: Vec<f32> = (0..w)
        .map(|x| bell(((x as f32 + 0.5) / wide - look.middle) / 0.33))
        .collect();
    let mut out = Vec::with_capacity(glass.spots.len() * 4);
    for (at, spot) in glass.spots.iter().enumerate() {
        if spot.cover == 0 {
            out.extend_from_slice(&[0; 4]);
            continue;
        }
        let (column, row) = (at % w as usize, at / w as usize);
        let near = columns[column];
        let part = |v: u8| f32::from(v) / 255.0;
        let low = (row as f32 + 0.5) / high;
        // A round light that stands on the lower edge.
        let across = (column as f32 + 0.5 - look.middle * wide) / high * 0.62;
        let away = (across.hypot(1.05 - low) / 0.95).min(1.0);
        let mut light = (1.0 - away).powi(2) * pool_most + part(spot.bend) * near * 0.32 * k * k;
        light +=
            part(spot.rim) * (rim_most * (0.22 + 0.62 * part(spot.corner)) + near * 0.45 * k * k);
        if pressed {
            // A soft wave of light runs out from where the press hit.
            let far = ((column as f32 - press_x * wide) / high)
                .hypot((row as f32 - press_y * high) / high);
            let reach = spread * (wide / high) * 1.15;
            let wave = bell((far - reach) / (0.30 + 0.35 * spread)) * (1.0 - spread).powi(2);
            light += wave * 0.42 + wave * part(spot.rim) * 0.5;
        }
        let light = light.min(1.0);
        // Half a level of fixed grain hides the steps of 8-bit color.
        let grain = (column as u32).wrapping_mul(0x9e37) ^ (row as u32).wrapping_mul(0x79b9);
        let grain = ((grain.wrapping_mul(0x5bd1) >> 8) & 0xff) as f32 / 255.0;
        // Light adds to what shows: over a clear pill it brings its own body.
        let shown = light + solid * (1.0 - light);
        for channel in 0..3 {
            let under = base[channel] * solid * (1.0 - light);
            let v = (color[channel] * light + under) / shown.max(0.001);
            out.push((v * 254.0 + grain) as u8);
        }
        out.push((part(spot.cover) * shown * 255.0).round() as u8);
    }
    out
}

#[derive(Default)]
struct Kept {
    glasses: Vec<Rc<Glass>>,
    /// The last used stands at the end.
    pictures: Vec<(Key, Arc<RenderImage>)>,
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

/// The moving picture a button drew last, to let go of once the next one is there.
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
    KEPT.with(|kept| {
        let pictures = &mut kept.borrow_mut().pictures;
        if let Some(at) = last.and_then(|last| pictures.iter().position(|(k, _)| *k == last)) {
            pictures.remove(at);
        }
        let over = pictures.len().saturating_sub(PICTURES_MAX);
        pictures.drain(..over);
    });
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
            color: hex(0xd6e4f2),
            rest: hex(0x10161d),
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
        // Clear outside the round corner, a plain dark pill in the middle.
        assert_eq!(pixels(&glass, &look())[3], 0);
        assert!(green(&look(), 112, 44) < 30);
        let press = |spread| Look {
            press: ([0.5, 0.5], spread),
            ..look()
        };
        assert!(green(&press(0.05), 112, 44) > green(&press(0.6), 112, 44));
        assert!(green(&press(0.45), 180, 44) > green(&look(), 180, 44));
    }

    /// Hundreds of looks, resting and moving, leave no more pictures in memory than the limit.
    #[gpui::test]
    fn many_looks_hold_a_limited_number_of_pictures(cx: &mut gpui::TestAppContext) {
        use gpui::{Styled as _, point, px, size};
        let cx = cx.add_empty_window();
        let mut made = Vec::new();
        for frame in 0..400_u16 {
            let look = Look {
                light: f32::from(frame % 100 + 1) / STEPS,
                middle: f32::from(frame / 100) / 4.0,
                ..look()
            };
            let area = size(px(20.0), px(10.0));
            cx.draw(point(px(0.0), px(0.0)), area, |_, _| {
                gpui::canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        let moving = frame % 2 == 0;
                        paint(&look, bounds, 5.0, moving, &mut Passing::default(), window);
                    },
                )
                .size_full()
            });
            KEPT.with_borrow(|kept| {
                let (_, last) = kept.pictures.last().expect("a picture");
                made.push(Arc::downgrade(last));
            });
        }
        let live = made.iter().filter(|image| image.strong_count() > 0).count();
        assert_eq!(live, PICTURES_MAX, "of {} pictures", made.len());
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
