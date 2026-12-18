//! mosaic-reveal: a picture or clip builds out of flat-colored cells (each the picture's mean color
//! there) that arrive in an order, merge into coarser blocks and resolve to the clean picture by
//! the end; mode out runs it backwards as an exit. One call drives the mosaic effect's progress.
//!
//! Defaults from the reference: 4 s (its reveal ran from the cut to the clean photo in 100 frames at
//! 25 fps), cells 30 px with gaps of 9 and corners of 2 on a frame 1080 px on its short side (other
//! frames scale them, so a 720p or 4K edit gets the same number of cells across), clustered order,
//! 2 dots and 2 merges, and a linear ease (cells arrived at an even rate).
use super::fields::Input;
use super::kit::{LINEAR, effect, span, with};
use super::runner::{Behavior, Ctx, Finish};
use crate::BlocksError;
use crate::scene::values::{Fields, Object, round, whole};
use serde_json::{Value, json};

pub const MOSAIC_REVEAL: Behavior = Behavior::new(mosaic_reveal);

fn mosaic_reveal(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let layer = ctx.named("layer")?;
    let out = input.text("mode") == Some("out");
    let short = ctx.frame.width.min(ctx.frame.height) / 1080.0;
    let k = if short.is_finite() && short != 0.0 {
        short
    } else {
        1.0
    };
    let sized = |value: f64| whole(value * k * 2.0) / 2.0;
    let cell = input
        .amount("cell")
        .unwrap_or_else(|| whole(30.0 * k).max(4.0));
    let gap = input.amount("gap").unwrap_or_else(|| sized(9.0));
    let order = input.text("order").unwrap_or("clusters");
    let mut to = json!({
        "cell": cell,
        "gap": gap,
        "radius": input.amount("radius").unwrap_or_else(|| sized(2.0)),
        "order": order,
        "angle": input.amount("angle").unwrap_or(0.0),
        "merges": input.amount("merges").unwrap_or(2.0),
        "dots": input.amount("dots").unwrap_or(2.0),
    });
    let seed = match input.amount("seed") {
        Some(seed) => seed,
        None => (ctx.rng.roll() * 1000.0).floor(),
    };
    to["seed"] = json!(seed);
    if let Some(outline) = input.text("outline") {
        to["outline"] = json!(1);
        to["outlineColor"] = json!(outline);
    }
    let (from, end) = if out { (1.0, 0.0) } else { (0.0, 1.0) };
    to["progress"] = json!(end);
    let easing = ctx.ease(LINEAR);
    let (name, part) = if out {
        ("Mosaic out", "out")
    } else {
        ("Mosaic reveal", "in")
    };
    let at = span(ctx.start, ctx.duration);
    let note = format!(
        "mosaic-reveal {}: {cell} px cells, gap {gap}, {order}, {part} over {} s",
        layer.string("id"),
        round(ctx.duration)
    );
    // keepStill both: before the start the from value holds (hidden for in, whole for out), after
    // the end the to value.
    let made = effect(name, "mosaic", at, easing, json!({ "progress": from }), to);
    ctx.animate_layer(
        layer,
        "layer",
        part,
        with(made, "keepStill", Value::from("both")),
    );
    ctx.note(note);
    Ok(Finish::at(round(ctx.end)))
}
