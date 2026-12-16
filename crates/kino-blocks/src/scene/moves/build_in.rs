//! build-in: the parts of a real UI come in one by one (the panel is empty for a beat after the
//! cut, then each row resolves from a soft blur, top row first, or result rows fade up a few
//! pixels, one after another). Made for the pieces split_image cuts from a screenshot, so the UI
//! on screen is the product's own pixels, never a redraw.
//!
//! finish resolve (the default): blur 6 px to sharp, opacity 0.3 to full, a rise of 1% of the
//! frame's height, expo-out over 0.4 s (later pieces a little longer), each piece 0.2 s after the
//! one before. fade: opacity only (the reduced-motion version). Each piece is hidden until its
//! turn; a tall piece settles longer.
use super::fields::Input;
use super::kit::{Curve, motion, show, span};
use super::runner::{Behavior, Ctx, Finish, Timing};
use crate::BlocksError;
use crate::scene::values::{Fields, Object, round, round_to};
use serde_json::{Value, json};

pub const BUILD_IN: Behavior = Behavior::new(build_in).timing(|input, _| Timing {
    length: Some(round(
        input.amount("empty").unwrap_or(0.0)
            + input.amount("stagger").unwrap_or(STAGGER) * pieces_after_first(input)
            + input.amount("each").unwrap_or(EACH) * 2.0,
    )),
    shortest: None,
});

/// Expo out: fast start, a long soft landing (the rows settle rather than slide).
const EXPO_OUT: Curve = Curve::Bezier([0.19, 1.0, 0.22, 1.0]);
const BLUR: f64 = 6.0;
const RISE: f64 = 0.01;
const FAINT: f64 = 0.3;
const STAGGER: f64 = 0.2;
const EACH: f64 = 0.4;

/// How many pieces come after the first (one piece when `layers` is not a list).
fn pieces_after_first(input: &Object) -> f64 {
    let count = input.entries("layers").map_or(1, <[Value]>::len);
    count.saturating_sub(1) as f64
}

/// One piece: its layer and where its top-left corner is on screen.
struct Piece<'a> {
    layer: &'a Object,
    x: f64,
    y: f64,
}

/// The pieces in the order the move was given them, each with its place on screen.
fn pieces_of<'a>(ctx: &Ctx<'a>, input: &Object) -> Result<Vec<Piece<'a>>, BlocksError> {
    let mut pieces: Vec<Piece> = Vec::new();
    for id in input.texts("layers") {
        let found = ctx.inside(id, "layers")?;
        if found.layer.string("type") == "audio" {
            return ctx.refuse(format!(
                "layers: {id} is a sound; give a layer that is drawn."
            ));
        }
        let top = ctx.box_at(found.top, ctx.start)?;
        pieces.push(Piece {
            layer: found.layer,
            x: top.x + found.area.x,
            y: top.y + found.area.y,
        });
    }
    let mut named: Vec<&str> = pieces
        .iter()
        .map(|piece| piece.layer.string("id"))
        .collect();
    named.sort_unstable();
    named.dedup();
    if named.len() != pieces.len() {
        return ctx.refuse("layers: a layer is named twice.".to_string());
    }
    Ok(pieces)
}

/// Puts the pieces in the asked order. A row a few pixels lower is still the same row: within 2%
/// of the frame, the other axis decides.
fn sort_pieces(ctx: &Ctx, input: &Object, pieces: &mut [Piece]) {
    let order = input.text("order").unwrap_or("top-down");
    if order == "given" {
        return;
    }
    let top_down = order == "top-down";
    let frame = ctx.frame;
    let near = (if top_down { frame.height } else { frame.width }) * 0.02;
    let along = |piece: &Piece| if top_down { piece.y } else { piece.x };
    let across = |piece: &Piece| if top_down { piece.x } else { piece.y };
    pieces.sort_by(|a, b| {
        if (along(a) - along(b)).abs() > near {
            along(a).total_cmp(&along(b))
        } else {
            across(a).total_cmp(&across(b))
        }
    });
}

/// A number of the layer, or `fallback` when it has none.
fn number_or(layer: &Object, key: &str, fallback: f64) -> f64 {
    layer.get(key).and_then(Value::as_f64).unwrap_or(fallback)
}

/// How long a piece takes. A big piece (a camera view over a row of buttons) settles longer than
/// a row: up to 1.6x `each` by the square root of its height over the middle piece's height. On
/// top, each later piece settles 6% longer (up to 1.4x), so equal rows never share one timing.
fn seconds_of(each: f64, height: f64, middle: f64, index: usize) -> f64 {
    let tall = (height / middle).sqrt().clamp(1.0, 1.6);
    let later = (1.0 + 0.06 * index as f64).min(1.4);
    round(each * tall * later)
}

/// The height of the middle piece, when they are put in a row by height.
fn middle_height(pieces: &[Piece]) -> f64 {
    let mut heights: Vec<f64> = pieces
        .iter()
        .map(|piece| piece.layer.number("height"))
        .collect();
    heights.sort_by(f64::total_cmp);
    match heights.get(heights.len() / 2) {
        Some(height) if *height != 0.0 => *height,
        _ => 1.0,
    }
}

fn build_in(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let mut pieces = pieces_of(ctx, input)?;
    sort_pieces(ctx, input, &mut pieces);
    let resolve = !ctx.reduced && input.text("finish").unwrap_or("resolve") == "resolve";
    let stagger = input.amount("stagger").unwrap_or(STAGGER);
    let each = input.amount("each").unwrap_or(EACH);
    let first = ctx.start + input.amount("empty").unwrap_or(0.0);
    let rise = round_to(ctx.frame.height * RISE, 1);
    let blur = round_to(BLUR * ctx.frame.scale(), 2);
    let middle = middle_height(&pieces);
    let mut end = first;
    for (index, piece) in pieces.iter().enumerate() {
        let layer = piece.layer;
        let start = round(first + stagger * index as f64);
        let seconds = seconds_of(each, layer.number("height"), middle, index);
        let opacity = number_or(layer, "opacity", 1.0);
        let (from, to) = if resolve {
            let layer_blur = number_or(layer, "blur", 0.0);
            let y = layer.number("y");
            (
                json!({
                    "opacity": round(FAINT * opacity),
                    "blur": round_to(layer_blur + blur, 2),
                    "y": round_to(y + rise, 1),
                }),
                json!({ "opacity": opacity, "blur": layer_blur, "y": y }),
            )
        } else {
            (json!({ "opacity": 0 }), json!({ "opacity": opacity }))
        };
        let (name, look) = if resolve {
            ("Resolve", "resolve")
        } else {
            ("Fade in", "fade")
        };
        let id = layer.string("id");
        ctx.animate_layer(layer, id, "show", show(start));
        let step = motion(name, span(start, seconds), EXPO_OUT, from, to);
        ctx.animate_layer(layer, id, look, step);
        end = end.max(start + seconds);
    }
    Ok(Finish::at(round(end)))
}
