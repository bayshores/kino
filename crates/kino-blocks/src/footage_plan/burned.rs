//! Burned-in marks (`engine/footage/burned.js`, the crop part): a channel logo or a site name drawn
//! into a found clip's own pixels, kept on its record as `footage.marks [{where, box}]` (fractions
//! of the file). `crop_past` answers the layer box that draws the clip with every mark outside the
//! frame; `mark_span` the words for where a mark sits.

use super::whole;
use serde_json::{Value, json};

/// `CUT_MOST`: a mark needing more than this share of the file cut off is too far from every edge.
pub const CUT_MOST: f64 = 0.45;
/// `MARK_PAD`: how far a mark box is widened on each side across (one 1/24 grid cell).
pub const MARK_PAD: f64 = 1.0 / 24.0;
/// `MARK_ZOOM_MOST`: the most zoom kino gives to crop a mark out.
pub const MARK_ZOOM_MOST: f64 = 1.35;
/// `MARKS_TRIED`: every side is tried for at most this many marks.
const MARKS_TRIED: usize = 6;
/// `SIDES`, in the original's order.
pub const SIDES: [&str; 4] = ["left", "right", "top", "bottom"];

/// `percent(value)`: a whole percent, never -0.
fn percent(value: f64) -> f64 {
    whole(value * 100.0) + 0.0
}

/// `markSpan(box)`: "2 to 18% across, 3 to 9% down".
pub fn mark_span(bx: [f64; 4]) -> String {
    let [x, y, w, h] = bx;
    format!(
        "{} to {}% across, {} to {}% down",
        super::js_num(percent(x)),
        super::js_num(percent(x + w)),
        super::js_num(percent(y)),
        super::js_num(percent(y + h))
    )
}

/// `paddedMark(box, pad)`: widened by `pad` across, inside the file.
pub fn padded_mark(bx: [f64; 4], pad: f64) -> [f64; 4] {
    let [x, y, w, h] = bx;
    let left = super::jmax(0.0, x - pad);
    let right = super::jmin(1.0, x + w + pad);
    [left, y, right - left, h]
}

/// A mark's `box` as four numbers (a missing one NaN, as destructuring reads it), when it is a list.
pub fn mark_box(mark: &Value) -> Option<[f64; 4]> {
    let list = mark.get("box")?.as_array()?;
    let at = |i: usize| list.get(i).and_then(Value::as_f64).unwrap_or(f64::NAN);
    Some([at(0), at(1), at(2), at(3)])
}

/// `clamp(value, low, high)`: `Math.min(Math.max(value, low), Math.max(low, high))`.
fn clamp(value: f64, low: f64, high: f64) -> f64 {
    super::jmin(super::jmax(value, low), super::jmax(low, high))
}

/// The cuts of one choice of sides: left, right, top, bottom.
type Cuts = [f64; 4];

struct Fit {
    scale: f64,
    window_x: f64,
    window_y: f64,
    total: f64,
    left: f64,
    top: f64,
}

/// What `cropPast` answers: the layer box, the cut off each side (% of the file) and the zoom.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CropFit {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub cut: [f64; 4],
    pub zoom: f64,
}

impl CropFit {
    pub fn to_value(&self) -> Value {
        json!({
            "x": self.x, "y": self.y, "width": self.width, "height": self.height,
            "cut": {"left": self.cut[0], "right": self.cut[1], "top": self.cut[2], "bottom": self.cut[3]},
            "zoom": self.zoom,
        })
    }
}

/// `cropPast(marks, frame, file, {center, scale, sides, pad})`.
pub fn crop_past(
    marks: &[Value],
    frame: (f64, f64),
    file: (f64, f64),
    center: [f64; 2],
    least: f64,
    sides: &[&str],
    pad: f64,
) -> Option<CropFit> {
    let boxes: Vec<[f64; 4]> = marks
        .iter()
        .filter(|mark| {
            mark.get("box")
                .and_then(Value::as_array)
                .is_some_and(|list| list.len() == 4)
        })
        .take(MARKS_TRIED)
        .filter_map(mark_box)
        .map(|bx| padded_mark(bx, pad))
        .collect();
    if boxes.is_empty() || !(frame.0 > 0.0 && frame.1 > 0.0 && file.0 > 0.0 && file.1 > 0.0) {
        return None;
    }
    let cover = super::jmax(frame.0 / file.0, frame.1 / file.1);
    let least = if least.is_nan() || least == 0.0 {
        0.0
    } else {
        least
    };
    let floor = super::jmax(cover, least);
    let options: Vec<Cuts> = boxes
        .iter()
        .map(|[x, y, w, h]| [x + w, 1.0 - x, y + h, 1.0 - y])
        .collect();
    let place = |cuts: Cuts| {
        let [l, r, t, b] = cuts;
        let scale = super::jmax(
            super::jmax(floor, frame.0 / (file.0 * (1.0 - l - r))),
            frame.1 / (file.1 * (1.0 - t - b)),
        );
        let window_x = frame.0 / (file.0 * scale);
        let window_y = frame.1 / (file.1 * scale);
        Fit {
            scale,
            window_x,
            window_y,
            total: l + r + t + b,
            left: clamp(center[0] - window_x / 2.0, l, 1.0 - r - window_x),
            top: clamp(center[1] - window_y / 2.0, t, 1.0 - b - window_y),
        }
    };
    let side_index: Vec<usize> = sides
        .iter()
        .filter_map(|side| SIDES.iter().position(|s| s == side))
        .collect();
    let mut best: Option<Fit> = None;
    fn choose(
        index: usize,
        cuts: Cuts,
        options: &[Cuts],
        sides: &[usize],
        place: &dyn Fn(Cuts) -> Fit,
        best: &mut Option<Fit>,
    ) {
        if index == options.len() {
            let fit = place(cuts);
            let better = match best {
                None => true,
                Some(b) => {
                    fit.scale < b.scale - 1e-9
                        || ((fit.scale - b.scale).abs() <= 1e-9 && fit.total < b.total)
                }
            };
            if better {
                *best = Some(fit);
            }
            return;
        }
        for &side in sides {
            if options[index][side] > CUT_MOST {
                continue;
            }
            let mut next = cuts;
            next[side] = super::jmax(cuts[side], options[index][side]);
            choose(index + 1, next, options, sides, place, best);
        }
    }
    choose(0, [0.0; 4], &options, &side_index, &place, &mut best);
    let fit = best?;
    let width = file.0 * fit.scale;
    let height = file.1 * fit.scale;
    Some(CropFit {
        x: whole(-fit.left * width),
        y: whole(-fit.top * height),
        width: whole(width),
        height: whole(height),
        cut: [
            percent(fit.left),
            percent(1.0 - fit.left - fit.window_x),
            percent(fit.top),
            percent(1.0 - fit.top - fit.window_y),
        ],
        zoom: whole((fit.scale / cover) * 100.0) / 100.0,
    })
}
