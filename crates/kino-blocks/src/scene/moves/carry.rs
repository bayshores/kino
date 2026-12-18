//! carry: one thing becomes the next shot (an app tile becomes a circle becomes a pill, a card
//! shrinks into a phone's screen). Good launch films never cut between ideas: the shape of one
//! shot travels into the shape of the next.
//!
//! The math is one carried box that travels from the first layer (or a part of it, fromRect) to
//! the second (or a part of it, toRect) on one expo-out curve. Both layers ride that box at once:
//! a shape (rectangle, ellipse) is resized to it, so its corners stay round and its fill and
//! corner radius turn into the target's; anything else (a picture, a group, text) is scaled
//! evenly about its center so the box fits it. In the middle third the target fades in over the
//! first (a crossfade of contents with no dip), and the first fades away in the last third.
//! With toRect the first stays inside the target (a card in a phone's screen), on top of it.
//! A later carry out of that target takes the landed card along (it rides the same box), so the
//! card never stays behind at full size.
use super::fields::Input;
use super::kit::{FADE, SETTLE, entering, hide, motion, span};
use super::runner::{Behavior, Ctx, Finish, refuse};
use crate::BlocksError;
use crate::formats::RectBox;
use crate::scene::values::{Fields, Object, round_to};
use kino_schema::Layer;
use serde_json::{Map, Value, json};

pub const CARRY: Behavior = Behavior::new(carry);

const NEAR: f64 = 1e-6;

/// A box on screen.
#[derive(Clone, Copy)]
struct Area {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl Area {
    fn center(&self) -> (f64, f64) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }
}

/// The part `rect` ([x, y, w, h] in % of the box) of a box on screen.
fn part_of(area: Area, rect: Option<&[f64]>) -> Area {
    let [rx, ry, rw, rh] = rect_or_whole(rect);
    Area {
        x: area.x + area.width * rx / 100.0,
        y: area.y + area.height * ry / 100.0,
        width: area.width * rw / 100.0,
        height: area.height * rh / 100.0,
    }
}

fn rect_or_whole(rect: Option<&[f64]>) -> [f64; 4] {
    match rect {
        Some(&[x, y, w, h, ..]) => [x, y, w, h],
        _ => [0.0, 0.0, 100.0, 100.0],
    }
}

fn is_shape(layer: &Object) -> bool {
    matches!(layer.string("type"), "rectangle" | "ellipse")
}

/// A layer's solid fill, when it has one drawn.
fn solid(layer: &Object) -> Option<&str> {
    let filled = matches!(
        layer.string("type"),
        "rectangle" | "ellipse" | "star" | "path"
    );
    let off = layer.get("fillEnabled") == Some(&Value::Bool(false));
    match layer.get("fill") {
        Some(Value::String(fill)) if filled && !off => Some(fill),
        _ => None,
    }
}

/// The values that put a layer's part `rect` on the carried box. A shape with no part is resized
/// to the box (radius and fill stay drawable); anything else keeps its size and is scaled evenly
/// about its center (the part's two scales averaged, so a phone never stretches).
fn ride(layer: &Object, state: &Layer, rect: Option<&[f64]>, area: Area) -> Map<String, Value> {
    let unit = |scale: f64| if scale.abs() == 0.0 { 1.0 } else { scale.abs() };
    let (sx, sy) = (unit(state.scale_x), unit(state.scale_y));
    let (cx, cy) = area.center();
    if is_shape(layer) && rect.is_none() {
        let (width, height) = (area.width / sx, area.height / sy);
        let made = json!({ "x": round_to(cx - width / 2.0, 1), "y": round_to(cy - height / 2.0, 1),
            "width": round_to(width, 1), "height": round_to(height, 1) });
        return made.as_object().cloned().unwrap_or_default();
    }
    let [rx, ry, rw, rh] = rect_or_whole(rect);
    let (width, height) = (state.width, state.height);
    let scale =
        ((area.width / (width * rw / 100.0)) * (area.height / (height * rh / 100.0))).sqrt();
    // The part's center in the layer's own box, and where it must be on screen.
    let u = width * (rx + rw / 2.0) / 100.0;
    let v = height * (ry + rh / 2.0) / 100.0;
    let made = json!({
        "x": round_to(cx - width / 2.0 - (u - width / 2.0) * scale, 1),
        "y": round_to(cy - height / 2.0 - (v - height / 2.0) * scale, 1),
        "scaleX": round_to(scale, 4), "scaleY": round_to(scale, 4) });
    made.as_object().cloned().unwrap_or_default()
}

/// The layer carry lands on, the offset of the groups around it and the top-level group that holds
/// it (when it is a split_image piece).
struct Landing<'a> {
    layer: &'a Object,
    offset: (f64, f64),
    holder: Option<&'a Object>,
}

/// The layer carry lands on: a top-level layer, or a split_image piece (a clipping group) inside a
/// group, whose box on screen is the target. The piece's groups must hold still and unscaled
/// through the carry, so its own x and y are its place on screen less their offset. Any other
/// layer inside a group names the group and the toRect that lands on the part.
fn landing<'a>(ctx: &mut Ctx<'a>, to: &str) -> Result<Landing<'a>, BlocksError> {
    let inside = ctx.inside(to, "to")?;
    let (layer, top, area) = (inside.layer, inside.top, inside.area);
    let parents = ctx.parents(layer.string("id"));
    // The top group and the toRect that lands on the layer's place in it.
    let on_top = || {
        let outer = parents.last().copied().unwrap_or(layer);
        let (wide, high) = (outer.number("width"), outer.number("height"));
        let rect = [
            area.x / wide,
            area.y / high,
            area.width / wide,
            area.height / high,
        ]
        .map(|value| round_to(value * 100.0, 1).to_string());
        format!(
            "give to: \"{top}\" with toRect: [{}] (where {to} sits in it)",
            rect.join(", ")
        )
    };
    let piece =
        layer.string("type") == "group" && layer.get("clipContent") == Some(&Value::Bool(true));
    if parents.is_empty() || !piece {
        return match ctx.layer(to, "to") {
            Ok(layer) => Ok(Landing {
                layer,
                offset: (0.0, 0.0),
                holder: None,
            }),
            Err(problem) if parents.is_empty() => Err(problem),
            Err(_) => refuse(format!(
                "carry to: {to} is inside the group {top}; {}, or carry onto a split_image piece.",
                on_top()
            )),
        };
    }
    let offset_at = |ctx: &Ctx, time: f64| -> Result<(f64, f64), BlocksError> {
        let (mut x, mut y) = (0.0, 0.0);
        for parent in &parents {
            let state = ctx.state_at(parent.string("id"), time)?;
            if (state.scale_x - 1.0).abs() > 1e-3
                || (state.scale_y - 1.0).abs() > 1e-3
                || state.rotation.abs() > 1e-3
            {
                return refuse(format!(
                    "carry to: {to} is inside {}, which is scaled or turned at {} s (ui-plane, frame); carry before it changes, or {}.",
                    parent.string("id"),
                    round_to(time, 2),
                    on_top()
                ));
            }
            x += state.x;
            y += state.y;
        }
        Ok((x, y))
    };
    let first = offset_at(ctx, ctx.start)?;
    let last = offset_at(ctx, ctx.end)?;
    if (first.0 - last.0).abs() > 0.5 || (first.1 - last.1).abs() > 0.5 {
        return refuse(format!(
            "carry to: {to} is inside {top}, which moves during the carry; carry after it settles, or {}.",
            on_top()
        ));
    }
    ctx.note(format!(
        "to: {to}, a piece inside {top}, lands at its place on screen"
    ));
    let holder = ctx.layer(top, "to")?;
    Ok(Landing {
        layer,
        offset: last,
        holder: Some(holder),
    })
}

/// Whether a layer's own hide falls inside the carry.
fn held_inside(ctx: &Ctx, layer: &Object) -> bool {
    ctx.enabled_on(layer.string("id")).iter().any(|step| {
        let start = step.number("start");
        step.string("kind") == "hide" && start >= ctx.start - NEAR && start < ctx.end - NEAR
    })
}

/// Whether an earlier carry landed this layer (its carry ended by `time`).
fn landed_by_carry(layer: &Object, time: f64) -> bool {
    let steps = layer.get("animations").and_then(Value::as_array);
    steps.into_iter().flatten().any(|entry| {
        let id = entry.get("id").and_then(Value::as_str).unwrap_or_default();
        let ends =
            entry["start"].as_f64().unwrap_or(0.0) + entry["duration"].as_f64().unwrap_or(0.0);
        id.ends_with(".from-carry") && ends <= time + NEAR
    })
}

fn to_area(found: RectBox) -> Area {
    Area {
        x: found.x,
        y: found.y,
        width: found.width,
        height: found.height,
    }
}

fn carry(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let a = ctx.layer(input.text("from").unwrap_or_default(), "from")?;
    let to = input.text("to").unwrap_or_default();
    let Landing {
        layer: b,
        offset,
        holder,
    } = landing(ctx, to)?;
    let (a_id, b_id) = (a.string("id"), b.string("id"));
    if a_id == b_id {
        return refuse("carry: from and to must be two layers.".into());
    }
    let (t0, d, end_at) = (ctx.start, ctx.duration, ctx.end);
    let from_rect = input.amounts("fromRect");
    let to_rect = input.amounts("toRect");
    let stays = to_rect.is_some();
    let a_state = ctx.state_at(a_id, t0)?;
    let b_state = ctx.state_at(b_id, end_at)?;
    // ctx.layer gives top-level layers only (a group when the layer is inside one), so both boxes
    // are in the scene's coordinates.
    let start = part_of(to_area(ctx.box_at(a_id, t0)?), from_rect.as_deref());
    let landed = to_area(ctx.box_at(b_id, end_at)?);
    let moved = Area {
        x: landed.x + offset.0,
        y: landed.y + offset.1,
        ..landed
    };
    let end = part_of(moved, to_rect.as_deref());
    let b_opacity = b_state.opacity;
    // What stays on top: the first when it lands inside the second, else the second fades in over
    // it. A piece is drawn where its group is: the group is what goes above or below.
    let b_top = holder.unwrap_or(b);
    let top_id = b_top.string("id");
    if stays && ctx.order(a_id) < ctx.order(top_id) {
        ctx.raise(a_id, top_id);
    }
    if !stays && ctx.order(top_id) < ctx.order(a_id) {
        ctx.raise(top_id, a_id);
    }
    if ctx.reduced {
        let shown = json!({ "opacity": b_opacity });
        let fade_in = entering(
            "Fade in",
            span(t0, d),
            FADE,
            json!({ "opacity": 0.0 }),
            shown,
        );
        ctx.animate_layer(b, "to", "in", fade_in);
        if !stays {
            let from = json!({ "opacity": a_state.opacity });
            let fade_out = motion(
                "Fade out",
                span(t0, d),
                FADE,
                from,
                json!({ "opacity": 0.0 }),
            );
            ctx.animate_layer(a, "from", "out", fade_out);
            ctx.animate_layer(a, "from", "hide", hide(end_at));
        } else if held_inside(ctx, a) {
            ctx.animate_layer(a, "from", "hide", hide(end_at));
        }
        return Ok(Finish::at(end_at));
    }
    // The look that travels: the corner radius, fill and turn go from the first to the second.
    // With toRect the first keeps its own look inside the slot.
    let from_fill = solid(a);
    let to_fill = if stays {
        solid(a)
    } else {
        solid(b).or(solid(a))
    };
    let look = |layer: &Object, at_start: bool| {
        let mut values = Map::new();
        let is_b = layer.string("id") == b_id;
        let is_a = layer.string("id") == a_id;
        if layer.string("type") == "rectangle" && !(is_b && stays) && !(is_a && from_rect.is_some())
        {
            let radius = if at_start || stays { a } else { b }.number("radius");
            values.insert("radius".into(), json!(round_to(radius, 1)));
        }
        if let (Some(_), Some(from), Some(to)) = (solid(layer), from_fill, to_fill)
            && from != to
        {
            values.insert("fill".into(), json!(if at_start { from } else { to }));
        }
        values
    };
    let turns = (a_state.rotation - b_state.rotation).abs() > 0.01;
    let turn = |at_start: bool| {
        let rotation = if at_start {
            a_state.rotation
        } else {
            b_state.rotation
        };
        round_to(rotation, 2)
    };
    // A piece rides in its group's coordinates: the boxes on screen less the group's offset.
    let path = |ctx: &mut Ctx,
                layer: &Object,
                state: &Layer,
                rect: Option<&[f64]>,
                role: &str,
                shift: Option<(f64, f64)>| {
        let pose = |area: Area, at_start: bool| {
            let mut values = ride(layer, state, rect, area);
            if let Some((sx, sy)) = shift {
                let x = values["x"].as_f64().unwrap_or(0.0);
                let y = values["y"].as_f64().unwrap_or(0.0);
                values.insert("x".into(), json!(round_to(x - sx, 1)));
                values.insert("y".into(), json!(round_to(y - sy, 1)));
            }
            values.extend(look(layer, at_start));
            if turns {
                values.insert("rotation".into(), json!(turn(at_start)));
            }
            Value::Object(values)
        };
        let carried = motion(
            "Carry",
            span(t0, d),
            SETTLE,
            pose(start, true),
            pose(end, false),
        );
        ctx.animate_layer(layer, role, "carry", carried);
    };
    path(ctx, a, &a_state, from_rect.as_deref(), "from", None);
    // Riders: layers an earlier carry landed inside the first (still shown, drawn above it,
    // centered in its box) travel with it: their centers keep their place in the carried box and
    // they scale with it, and they fade with it.
    let area = to_area(ctx.box_at(a_id, t0)?);
    let k = ((end.width / start.width) * (end.height / start.height)).sqrt();
    let mut riders = Vec::new();
    for layer in ctx.top_layers() {
        let id = layer.string("id");
        if id == a_id || id == b_id || id == top_id || ctx.order(id) <= ctx.order(a_id) {
            continue;
        }
        if !ctx.shown_at(id, t0) || !landed_by_carry(layer, t0) {
            continue;
        }
        let (cx, cy) = to_area(ctx.box_at(id, t0)?).center();
        if cx > area.x && cx < area.x + area.width && cy > area.y && cy < area.y + area.height {
            riders.push(layer);
        }
    }
    for rider in &riders {
        let id = rider.string("id");
        let state = ctx.state_at(id, t0)?;
        let (ox, oy) = to_area(ctx.box_at(id, t0)?).center();
        let ((ex, ey), (sx, sy)) = (end.center(), start.center());
        let cx = ex + (ox - sx) * k;
        let cy = ey + (oy - sy) * k;
        let from =
            json!({ "x": state.x, "y": state.y, "scaleX": state.scale_x, "scaleY": state.scale_y });
        let to = json!({ "x": round_to(cx - state.width / 2.0, 1), "y": round_to(cy - state.height / 2.0, 1),
            "scaleX": round_to(state.scale_x * k, 4), "scaleY": round_to(state.scale_y * k, 4) });
        ctx.animate_layer(
            rider,
            "from",
            "ride",
            motion("Ride", span(t0, d), SETTLE, from, to),
        );
        if !stays {
            // The second fades in over the riders too.
            if ctx.order(top_id) < ctx.order(id) {
                ctx.raise(top_id, id);
            }
            let from = json!({ "opacity": state.opacity });
            let out = span(t0 + 2.0 * d / 3.0, d / 3.0);
            let fade = motion("Crossfade out", out, FADE, from, json!({ "opacity": 0.0 }));
            ctx.animate_layer(rider, "from", "ride-out", fade);
            ctx.animate_layer(rider, "from", "ride-hide", hide(end_at));
        }
    }
    if !riders.is_empty() {
        let names: Vec<&str> = riders.iter().map(|layer| layer.string("id")).collect();
        let verb = if riders.len() == 1 { "rides" } else { "ride" };
        ctx.note(format!(
            "{} {verb} along (landed in {a_id} by an earlier carry)",
            names.join(", ")
        ));
    }
    let shift = holder.map(|_| offset);
    path(ctx, b, &b_state, to_rect.as_deref(), "to", shift);
    // With toRect the card stays, but a hold of its own that ends inside the carry would take it
    // off mid-carry: it stays to the carry's end instead, and a card whose hold ends later or
    // earlier gets nothing.
    if stays {
        if held_inside(ctx, a) {
            ctx.animate_layer(a, "from", "hide", hide(end_at));
        }
        for rider in &riders {
            if held_inside(ctx, rider) {
                ctx.animate_layer(rider, "from", "ride-hide", hide(end_at));
            }
        }
    }
    // Contents crossfade in the middle third: the second fades in over (or under) the first.
    let middle = span(t0 + d / 3.0, d / 3.0);
    let shown = json!({ "opacity": b_opacity });
    let fade_in = entering(
        "Crossfade in",
        middle,
        FADE,
        json!({ "opacity": 0.0 }),
        shown,
    );
    ctx.animate_layer(b, "to", "in", fade_in);
    if !stays {
        let from = json!({ "opacity": a_state.opacity });
        let out = span(t0 + 2.0 * d / 3.0, d / 3.0);
        let fade_out = motion("Crossfade out", out, FADE, from, json!({ "opacity": 0.0 }));
        ctx.animate_layer(a, "from", "out", fade_out);
        ctx.animate_layer(a, "from", "hide", hide(end_at));
    }
    Ok(Finish::at(end_at))
}
