//! Transitions between two beats: cut-on-motion, push and mask-wipe. One rewrites how the
//! outgoing layers leave (their exits end at the boundary) and how the incoming layers enter
//! (they start at the boundary or later, with their own timing), so the two are never on screen
//! together. Moves stop at the frame's edge: no layer is pushed partly out of the picture.
use super::build::{Context, animation, exit_length, is_text};
use super::style::{duration_of, easing_of};
use super::values::{Fields, Object, create_layer, round, whole};
use crate::BlocksError;
use kino_schema::LayerType;
use serde_json::{Value, json};

/// Every transition's name and what it does.
pub const TRANSITIONS: [(&str, &str); 3] = [
    (
        "cut-on-motion",
        "the outgoing beat moves up and away; the incoming beat carries on upward into place, so the motion hides the cut",
    ),
    (
        "push",
        "the outgoing beat slides out to the left; the incoming beat slides in from the right",
    ),
    (
        "mask-wipe",
        "an accent bar sweeps across the frame; the incoming beat is revealed behind it",
    ),
];

/// The transition names, for messages.
pub fn transition_names() -> String {
    TRANSITIONS.map(|(name, _)| name).join(", ")
}

/// The moment between two beats: the layers on both sides (changed in place), its seconds in the
/// scene and the ID a new layer is named after.
pub struct Boundary<'a> {
    pub outgoing: &'a mut [Object],
    pub incoming: &'a mut [Object],
    pub at: f64,
    pub id: &'a str,
}

// Entrances that change a size, an arc or a reveal stay as they are: they are a shape drawing
// itself, not a layer arriving.
const KEEP_KEYS: [&str; 4] = ["width", "height", "sweep", "reveal"];
// The seconds between the end of the holds and the first exit.
const SETTLE: f64 = 0.1;

fn animations(layer: &Object) -> impl Iterator<Item = &Object> {
    let list = layer.get("animations").and_then(Value::as_array);
    list.into_iter().flatten().filter_map(Value::as_object)
}

fn animation_mut(layer: &mut Object, wanted: impl Fn(&Object) -> bool) -> Option<&mut Object> {
    let list = layer.get_mut("animations")?.as_array_mut()?;
    list.iter_mut()
        .filter_map(Value::as_object_mut)
        .find(|animation| wanted(animation))
}

fn is_hold(animation: &Object) -> bool {
    animation.string("id").ends_with(".hold")
}

fn keeps(animation: &Object) -> bool {
    ["from", "to"].iter().any(|side| {
        let side = animation.get(*side).and_then(Value::as_object);
        side.is_some_and(|side| KEEP_KEYS.iter().any(|key| side.contains_key(*key)))
    })
}

// How long a layer's exit takes: about 65% of its entrance (a pop counts its scale too).
fn leave_length(ctx: &Context, layer: &Object, fallback: f64) -> f64 {
    let id = format!("{}.in", layer.string("id"));
    let Some(entering) = animations(layer).find(|animation| animation.string("id") == id) else {
        return fallback;
    };
    let start = entering.number("start");
    let longest = animations(layer)
        .filter(|animation| {
            animation.string("kind") != "out" && (animation.number("start") - start).abs() < 1e-6
        })
        .map(|animation| animation.number("duration"))
        .fold(0.0, f64::max);
    exit_length(ctx, layer, longest)
}

// Space to the frame's edge, at most `most`.
fn room(space: f64, most: f64) -> f64 {
    space.floor().min(most).max(0.0)
}

// The exit of one outgoing layer, from where its hold drift left it.
fn exit_of(name: &str, ctx: &Context, layer: &Object, at: f64) -> Object {
    let length = leave_length(ctx, layer, duration_of("standard", ctx.style.feel.position));
    let easing = json!(easing_of("exit", ctx.style.feel.intensity));
    let held = |key: &str| {
        let hold = animations(layer).find(|animation| is_hold(animation));
        hold.and_then(|hold| hold.get("to")?.get(key)?.as_f64())
            .unwrap_or_else(|| layer.number(key))
    };
    let decor = layer.string("role") == "decor" && !is_text(layer);
    let (title, key, from, to) = if ctx.reduced || name == "mask-wipe" || decor {
        let (from, to) = (json!({"opacity": 1.0}), json!({"opacity": 0.0}));
        return animation("Fade out", "out", at - length, length, easing, from, to);
    } else if name == "push" {
        let x = held("x");
        (
            "Push out",
            "x",
            x,
            x - room(x, whole(ctx.frame.width * 0.1)),
        )
    } else {
        let y = held("y");
        (
            "Move out",
            "y",
            y,
            y - room(y, whole(ctx.frame.height * 0.08)),
        )
    };
    let (from, to) = (
        json!({"opacity": 1.0, key: from}),
        json!({"opacity": 0.0, key: to}),
    );
    animation(title, "out", at - length, length, easing, from, to)
}

fn leave(name: &str, ctx: &Context, outgoing: &mut [Object], at: f64) {
    for layer in outgoing.iter_mut() {
        let id = format!("{}.out", layer.string("id"));
        let mut exit = exit_of(name, ctx, layer, at);
        exit.put("id", id.as_str());
        if let Some(Value::Array(list)) = layer.get_mut("animations") {
            list.retain(|animation| animation["id"] != id.as_str());
            list.push(Value::Object(exit));
        }
    }
    // The holds end a moment before the first exit starts, all at once (the group drifts as one).
    let first = outgoing
        .iter()
        .filter_map(|layer| {
            animations(layer)
                .find(|animation| animation.string("kind") == "out")
                .map(|exit| exit.number("start"))
        })
        .fold(f64::INFINITY, f64::min);
    for hold in outgoing
        .iter_mut()
        .filter_map(|layer| animation_mut(layer, is_hold))
    {
        let (start, length) = (hold.number("start"), hold.number("duration"));
        if first.is_finite() && start + length > first - SETTLE {
            hold.put("duration", round((first - SETTLE - start).max(0.1)));
        }
    }
}

// Entrances start at the boundary or later and take the transition's direction.
fn arrive(name: &str, ctx: &Context, layer: &mut Object, at: f64) {
    let id = layer.string("id").to_string();
    let (x, y) = (layer.number("x"), layer.number("y"));
    let right = ctx.frame.width - (x + layer.number("width"));
    let down = ctx.frame.height - (y + layer.number("height"));
    let entrance = format!("{id}.in");
    let Some(entering) = animation_mut(layer, |animation| {
        animation.string("id") == entrance && !keeps(animation)
    }) else {
        return;
    };
    let start = entering.number("start");
    let start = if start < at { round(at) } else { start };
    entering.put("start", start);
    if !ctx.reduced {
        let (title, from, to) = match name {
            "push" => {
                let far = room(right, whole(ctx.frame.width * 0.1));
                (
                    "Push in",
                    json!({"opacity": 0.0, "x": x + far}),
                    json!({"opacity": 1.0, "x": x}),
                )
            }
            "cut-on-motion" => {
                let far = room(down, whole(ctx.frame.height * 0.08));
                (
                    "Move in",
                    json!({"opacity": 0.0, "y": y + far}),
                    json!({"opacity": 1.0, "y": y}),
                )
            }
            _ => {
                entering.put("unit", "layer");
                entering.put("stagger", 0.0);
                entering.remove("textClip");
                entering.put("easing", ctx.move_easing());
                let reveal = |progress: f64| json!({"reveal": {"direction": "right", "softness": 0.15, "progress": progress}});
                ("Wipe in", reveal(0.0), reveal(1.0))
            }
        };
        entering.put("name", title);
        entering.put("from", from);
        entering.put("to", to);
    }
    // A move's short fade-in starts with its move.
    let fade = format!("{id}.fade");
    if let Some(fade) = animation_mut(layer, |animation| animation.string("id") == fade) {
        fade.put("start", start);
    }
}

/// Applies the transition called `name`. Returns the new layers that go on top (mask-wipe's bar).
pub fn apply_transition(
    name: &str,
    ctx: &Context,
    boundary: Boundary,
) -> Result<Vec<Object>, BlocksError> {
    if !TRANSITIONS.iter().any(|(known, _)| *known == name) {
        return Err(ctx.error(format!(
            "Unknown transition \"{name}\". Transitions: {}.",
            transition_names()
        )));
    }
    let at = boundary.at;
    leave(name, ctx, boundary.outgoing, at);
    for layer in boundary.incoming {
        arrive(name, ctx, layer, at);
    }
    if name != "mask-wipe" || ctx.reduced {
        return Ok(Vec::new());
    }
    // The bar crosses the whole frame once the outgoing beat has gone, ahead of the incoming
    // reveal. A little blur stands in for motion blur so the fast pan does not judder.
    let (width, height) = (ctx.frame.width, ctx.frame.height);
    let wide = whole(width * 0.22);
    let id = format!("{}-bar", boundary.id);
    let (from, to) = (json!({"x": -wide}), json!({"x": width}));
    let mut sweep = animation("Sweep", "custom", at, 0.7, ctx.move_easing(), from, to);
    sweep.put("id", format!("{id}.sweep"));
    Ok(vec![create_layer(
        LayerType::Rectangle,
        json!({
            "id": id, "name": "Wipe bar", "x": -wide, "y": 0.0, "width": wide, "height": height,
            "fill": ctx.style.paint("accent"), "blur": whole(width * 0.004).max(4.0),
            "role": "decor", "allowOverlap": true,
            "recipe": {"name": "mask-wipe", "instance": id}, "animations": [sweep],
        }),
    )])
}
