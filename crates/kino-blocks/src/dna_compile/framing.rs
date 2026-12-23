//! Which part of a clip stays in the frame when the clip has another shape than the cut.

use super::*;

/// Where to look in `clip` while it plays `from..to`: the middle of the boxes seen there, else of
/// the box nearest in time, as fractions of the picture.
fn look_at(clip: &DnaClipMeta, from: f64, to: f64) -> Option<(f64, f64)> {
    let middle = |b: &[f64; 4]| (b[0] + b[2] / 2.0, b[1] + b[3] / 2.0);
    let seen: Vec<(f64, f64)> = (clip.looks.iter())
        .filter(|(at, _)| *at >= from && *at <= to)
        .map(|(_, b)| middle(b))
        .collect();
    if seen.is_empty() {
        let away = |at: f64| (from - at).max(at - to);
        return (clip.looks.iter())
            .min_by(|a, b| away(a.0).total_cmp(&away(b.0)))
            .map(|(_, b)| middle(b));
    }
    let count = seen.len() as f64;
    let sum = (seen.iter()).fold((0.0, 0.0), |sum, at| (sum.0 + at.0, sum.1 + at.1));
    Some((sum.0 / count, sum.1 / count))
}

/// The top left corner of a picture of `size` that covers `frame` with the subject as near the
/// middle as it goes. `overscan` keeps the room a camera move needs on every side.
pub(super) fn aim(
    clip: &DnaClipMeta,
    (from, to): (f64, f64),
    frame: (f64, f64),
    size: (f64, f64),
    overscan: f64,
) -> (f64, f64) {
    let (cx, cy) = look_at(clip, from, to).unwrap_or((0.5, 0.5));
    let side = |frame: f64, size: f64, center: f64| {
        let room = (frame * (overscan - 1.0) / 2.0).min((size - frame) / 2.0);
        (frame / 2.0 - center * size)
            .clamp(frame - size + room, -room)
            .round()
    };
    (side(frame.0, size.0, cx), side(frame.1, size.1, cy))
}
