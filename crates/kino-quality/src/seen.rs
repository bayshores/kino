//! Whether what a rule says of a layer is so in the picture. The rules read boxes and colors from
//! the project. A program can move, bend or eat a layer, and an opaque layer can hide it, so a
//! finding that rests on where two layers sit is looked at in the drawn frame first.

use crate::check_view::{CheckView, ViewItem, is_text, overlap_area};
use crate::pixels::{CachedFrameProvider, RenderFrameRequest, RgbaFrame, scaled_dims};
use crate::programs::{over, see_through, touching};
use crate::types::{Finding, FixSpec, Rect};

/// Width of the pictures the layers are looked for in.
const LOOK_WIDTH: u32 = 640;
/// A channel this many levels off the picture without the layer is the layer's.
const LEVELS: u8 = 12;
/// Pixels that count as something seen.
const PIXELS: usize = 6;

/// Whether an opaque layer above fills the frame at a sample, so `item` is likely not in the
/// picture. A picture can have holes: a drawn frame has the last word.
pub(crate) fn buried(view: &CheckView, item: &ViewItem, index: usize) -> bool {
    let chain = view.chain_of(item);
    view.items.iter().any(|top| {
        top.z > item.z
            && top.opaque
            && top.painted
            && !top.is_mask
            && !matches!(top.kind.as_str(), "text" | "group")
            && f64::from(top.samples.opacity[index]) * top.paint_alpha.unwrap_or(1.0) >= 0.9
            && view.frame_share(view.visible_box_at(top, index)) >= 0.95
            && !chain.iter().any(|up| up.id == top.id)
            && !see_through(view, top, index)
    })
}

/// Whether the project alone cannot say how `item` looks at a sample.
fn in_doubt(view: &CheckView, item: &ViewItem, index: usize) -> bool {
    touching(view, item, index) || buried(view, item, index)
}

/// Whether a program reads the layer's picture, so it may be there only for that.
pub(crate) fn feeds_a_program(view: &CheckView, item: &ViewItem) -> bool {
    view.program_inputs.iter().any(|(_, read)| *read == item.id)
}

/// Where a layer shows in the drawn picture: `None` when nothing of it does, or no frame was drawn.
fn shows_at(
    view: &CheckView,
    provider: &CachedFrameProvider<'_>,
    item: &ViewItem,
    index: usize,
) -> Option<Rect> {
    let (width, height) = scaled_dims(view, LOOK_WIDTH);
    let whole = RenderFrameRequest {
        width,
        height,
        no_grain: true,
        ..RenderFrameRequest::default()
    };
    let mut without = whole.clone();
    if is_text(item) {
        // Its box stays, so a program that reads it still runs.
        without.blank_text.push(item.id.clone());
    } else {
        without.hide.push(item.id.clone());
    }
    let draw = |request: &RenderFrameRequest| {
        let frame = provider.render_with_options(&view.scene_id, view.times[index], request);
        frame.ok()
    };
    let (with, without) = (draw(&whole)?, draw(&without)?);
    changed_box(&with, &without)
}

fn changed_box(a: &RgbaFrame, b: &RgbaFrame) -> Option<Rect> {
    let (mut found, mut count) = ([u32::MAX, u32::MAX, 0, 0], 0);
    for y in 0..a.height {
        for x in 0..a.width {
            let (p, q) = (a.pixel(x, y), b.pixel(x, y));
            if (0..3).any(|c| p[c].abs_diff(q[c]) > LEVELS) {
                count += 1;
                found = [
                    found[0].min(x),
                    found[1].min(y),
                    found[2].max(x + 1),
                    found[3].max(y + 1),
                ];
            }
        }
    }
    let [x0, y0, x1, y1] = found.map(f64::from);
    (count >= PIXELS).then(|| Rect::new(x0, y0, x1, y1))
}

/// Whether two layers show in one place at any of a few moments of the finding.
fn meet(
    view: &CheckView,
    provider: &CachedFrameProvider<'_>,
    one: &ViewItem,
    two: &ViewItem,
    span: (usize, usize),
) -> bool {
    let (from, to) = span;
    let mut moments = vec![usize::midpoint(from, to), from, to];
    moments.dedup();
    moments.into_iter().any(|index| {
        let boxes = shows_at(view, provider, one, index).zip(shows_at(view, provider, two, index));
        boxes.is_some_and(|(one, two)| overlap_area(one, two) > 0.0)
    })
}

/// Whether a fix puts something at a place on the canvas.
fn places(fix: Option<&FixSpec>) -> bool {
    matches!(
        fix,
        Some(
            FixSpec::Move { .. }
                | FixSpec::Transform { .. }
                | FixSpec::Item { .. }
                | FixSpec::Reorder { .. }
                | FixSpec::Plate { .. }
                | FixSpec::Group { .. }
        )
    )
}

/// Whether a finding stands. One about two layers in one place is looked at in the drawn picture
/// when a program or an opaque layer has a say in it, and left out when it cannot be. A fix that
/// was worked out from the project alone is never applied by itself to such a layer.
pub(crate) fn stands(
    view: &CheckView,
    provider: Option<&CachedFrameProvider<'_>>,
    finding: &mut Finding,
) -> bool {
    let named = |id: &Option<String>| id.as_deref().and_then(|id| view.item_by_id(id));
    let Some(item) = named(&finding.item_id) else {
        return true;
    };
    if item.in_room {
        // A camera that passes a layer crops, grows and pans it on purpose, and what stands in
        // front there is a matter of depth.
        let passing = ["judder", "crop_no_subject", "lone_zoom", "narrow_window"];
        let depth = named(&finding.other_id).is_some_and(|other| other.in_room);
        if passing.contains(&finding.rule.as_str())
            || (depth && finding.rule == "overlay_covers_subject")
        {
            return false;
        }
        // Canvas places worked out from the picture mean nothing to a layer in a place.
        if places(finding.fix.as_ref()) {
            finding.fix = Some(FixSpec::hint(
                "Move the camera, or the layer in the place (x, y, translateZ), and look again.",
            ));
        }
    }
    let from = finding.at.map_or(0, |at| view.frame_at(at));
    let to = finding.until.map_or(from, |at| view.frame_at(at)).max(from);
    let in_doubt = |item: &ViewItem| (from..=to).any(|index| in_doubt(view, item, index));

    let lettered =
        |item: &ViewItem| is_text(item) || matches!(item.role.as_deref(), Some("logo" | "cta"));
    if matches!(finding.rule.as_str(), "overlap" | "text_ghost")
        && let Some(other) = named(&finding.other_id)
    {
        if lettered(other) {
            if !in_doubt(item) && !in_doubt(other) {
                return true;
            }
            return provider.is_some_and(|provider| meet(view, provider, item, other, (from, to)));
        }
        // A layer that covers or clips text: where a program draws either, the boxes say nothing.
        if feeds_a_program(view, item)
            || [item, other].into_iter().any(|item| over(view, item, from))
            || buried(view, item, from)
        {
            return false;
        }
    }
    // Whether a program's picture hides what is under it only the drawn frame can say.
    if matches!(
        finding.rule.as_str(),
        "covered_layer" | "overlay_covers_subject"
    ) && let Some(other) = named(&finding.other_id)
    {
        let (top, under) = if item.z > other.z {
            (item, other)
        } else {
            (other, item)
        };
        let mut moments = vec![usize::midpoint(from, to), from, to];
        moments.dedup();
        if moments.iter().any(|&index| over(view, top, index)) {
            return provider.is_some_and(|provider| {
                !moments
                    .iter()
                    .any(|&index| shows_at(view, provider, under, index).is_some())
            });
        }
    }
    if places(finding.fix.as_ref())
        && (in_doubt(item) || feeds_a_program(view, item))
        && let Some(fix) = finding.fix.as_mut()
    {
        fix.set_auto(false);
    }
    true
}
