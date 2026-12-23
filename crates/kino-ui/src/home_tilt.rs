//! The tilted copies of the pictures that float on Home. Each is made once, in the background.

use std::sync::{Arc, Mutex, PoisonError};

use gpui::{Context, RenderImage, Task, Window};

use super::{SLOTS, Slot};
use crate::motion::lerp;

/// A tilted copy of a poster, under the poster's picture id and the place it was made for.
type TiltKey = (usize, usize);
type Tilt = (TiltKey, Option<Arc<RenderImage>>);

/// Most tilted copies kept: one for every place, and as many again for posters that change.
const TILTS_KEPT: usize = SLOTS.len() * 2;

#[derive(Default)]
pub(super) struct Tilts {
    kept: Vec<Tilt>,
    job: Option<Task<()>>,
    done: Arc<Mutex<Option<Tilt>>>,
}

impl Tilts {
    /// The copy made for `key`: `None` before it is made, `Some(None)` when it cannot be.
    pub(super) fn get(&self, key: TiltKey) -> Option<&Option<Arc<RenderImage>>> {
        self.kept
            .iter()
            .find(|(kept, _)| *kept == key)
            .map(|(_, image)| image)
    }

    /// Takes in a finished tilted copy, starts the next one, and lets the oldest go.
    pub(super) fn keep<V: 'static>(
        &mut self,
        wanted: Option<(TiltKey, Arc<RenderImage>)>,
        window: &mut Window,
        cx: &mut Context<V>,
    ) {
        let done = self
            .done
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(tilt) = done {
            self.job = None;
            self.kept.push(tilt);
            while self.kept.len() > TILTS_KEPT {
                if let (_, Some(old)) = self.kept.remove(0) {
                    cx.drop_image(old, Some(window));
                }
            }
            window.request_animation_frame();
        }
        if self.job.is_some() {
            return;
        }
        let Some((key, image)) = wanted else {
            return;
        };
        let work = cx.background_executor().spawn(async move {
            let slot = &SLOTS[key.1];
            let size = image.size(0);
            let (w, h) = (size.width.0.max(0) as usize, size.height.0.max(0) as usize);
            image
                .as_bytes(0)
                .and_then(|bytes| tilted_copy(bytes, w, h, slot))
                .and_then(|(bgra, w, h)| crate::shell::bgra_to_render_image(w, h, bgra))
        });
        let done = self.done.clone();
        self.job = Some(cx.spawn(async move |view, cx| {
            let image = work.await;
            *done.lock().unwrap_or_else(PoisonError::into_inner) = Some((key, image));
            view.update(cx, |_, cx| cx.notify()).ok();
        }));
    }
}

/// Room around a tilted copy for its corners and its shadow, as a share of the picture's width.
pub(super) const TILT_MARGIN: f32 = 0.15;

/// The picture of `slot` turned by its tilt, with round smooth corners and a soft shadow on a
/// clear ground. GPUI cannot turn a picture, so this is drawn once. Bytes in and out are BGRA.
fn tilted_copy(bgra: &[u8], w: usize, h: usize, slot: &Slot) -> Option<(Vec<u8>, u32, u32)> {
    if w == 0 || h == 0 || bgra.len() < w * h * 4 {
        return None;
    }
    // One and a half pixels per point: the posters themselves are 320 pixels wide.
    let scale = 1.5;
    let (pw, ph) = (slot.w * scale, slot.w * scale * 9.0 / 16.0);
    let margin = pw * TILT_MARGIN;
    let (ow, oh) = (
        (pw + margin * 2.0).round() as usize,
        (ph + margin * 2.0).round() as usize,
    );
    let (sin, cos) = slot.tilt.to_radians().sin_cos();
    let radius = 10.0 * scale;
    let (blur, light) = if slot.far { (3.0, 0.5) } else { (0.0, 1.0) };
    let cover = (pw / w as f32).max(ph / h as f32);

    let take = |x: f32, y: f32| -> [f32; 3] {
        let (x, y) = (x.clamp(0.0, (w - 1) as f32), y.clamp(0.0, (h - 1) as f32));
        let (x0, y0) = (x as usize, y as usize);
        let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
        let (fx, fy) = (x.fract(), y.fract());
        let at = |x: usize, y: usize, c: usize| f32::from(bgra[(y * w + x) * 4 + c]);
        [0, 1, 2].map(|c| {
            lerp(
                lerp(at(x0, y0, c), at(x1, y0, c), fx),
                lerp(at(x0, y1, c), at(x1, y1, c), fx),
                fy,
            )
        })
    };
    // Distance to the edge of the round-cornered picture, inside is below 0.
    let edge = |x: f32, y: f32| -> f32 {
        let (qx, qy) = (x.abs() - (pw * 0.5 - radius), y.abs() - (ph * 0.5 - radius));
        qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius
    };

    let mut out = vec![0; ow * oh * 4];
    for (at, pixel) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let x = (at % ow) as f32 + 0.5 - ow as f32 * 0.5;
        let y = (at / ow) as f32 + 0.5 - oh as f32 * 0.5;
        let turn = |x: f32, y: f32| (x * cos + y * sin, y * cos - x * sin);
        let (px_, py) = turn(x, y);
        let inside = (0.5 - edge(px_, py)).clamp(0.0, 1.0);
        let (sx, sy) = turn(x, y - 8.0 * scale);
        let reach = 20.0 * scale;
        let far = ((edge(sx, sy) + reach * 0.4) / reach).clamp(0.0, 1.0);
        let shadow = 0.5 * (1.0 - far) * (1.0 - far);
        let alpha = inside + shadow * (1.0 - inside);
        if alpha <= 0.0 {
            continue;
        }
        if inside > 0.0 {
            let (ix, iy) = (
                px_ / cover + w as f32 * 0.5 - 0.5,
                py / cover + h as f32 * 0.5 - 0.5,
            );
            let color = if blur > 0.0 {
                let mut sum = [0.0; 3];
                for by in -2..=2 {
                    for bx in -2..=2 {
                        let c = take(ix + bx as f32 * blur, iy + by as f32 * blur);
                        for (sum, c) in sum.iter_mut().zip(c) {
                            *sum += c / 25.0;
                        }
                    }
                }
                sum
            } else {
                take(ix, iy)
            };
            for (p, c) in pixel.iter_mut().zip(color) {
                *p = (c * light * inside / alpha).round().min(255.0) as u8;
            }
        }
        pixel[3] = (alpha * 255.0).round() as u8;
    }
    Some((out, ow as u32, oh as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tilted_copy_has_clear_corners_and_a_whole_middle() {
        let red = [0, 0, 255, 255].repeat(32 * 18);
        let (out, w, h) = tilted_copy(&red, 32, 18, &SLOTS[0]).unwrap();
        assert_eq!(out[3], 0);
        let middle = ((h / 2 * w + w / 2) * 4) as usize;
        assert_eq!(&out[middle..middle + 4], &[0, 0, 255, 255]);
    }
}
