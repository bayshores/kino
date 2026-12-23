//! Transitions between two beats: legacy transitions (cut-on-motion, push, mask-wipe) and
//! overlapping optical cinema transitions (whip-pan, whip-zoom, whip-spin, subject-matte-wipe,
//! clock-wipe, diamond-wipe, barn-wipe, film-burn, light-leak, match-motion).
use super::build::{Context, animation, exit_length, is_text};
use super::style::{duration_of, easing_of};
use super::values::{Fields, Object, create_layer, round, round_to, whole};
use crate::BlocksError;
use kino_schema::LayerType;
use serde_json::{Value, json};

/// The three original compose transitions, preserved for catalog parity.
pub(crate) const LEGACY_TRANSITIONS: [(&str, &str); 3] = [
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

/// Every transition's name and what it does (legacy + optical cinema transitions).
pub const TRANSITIONS: [(&str, &str); 13] = [
    LEGACY_TRANSITIONS[0],
    LEGACY_TRANSITIONS[1],
    LEGACY_TRANSITIONS[2],
    (
        "whip-pan",
        "overlapping velocity-ramped horizontal whip with directional blur, edge-fill mirror padding, chromatic fringe, and inertia settle",
    ),
    (
        "whip-zoom",
        "overlapping punch-zoom with radial zoom blur, edge-fill mirror padding, chromatic fringe, and velocity-matched settle",
    ),
    (
        "whip-spin",
        "overlapping rotational whip with spin blur, edge-fill mirror corner protection, chromatic fringe, and matched angular inertia",
    ),
    (
        "subject-matte-wipe",
        "overlapping feathered iris optical wipe centered on the subject with a glowing edge and depth handoff",
    ),
    (
        "clock-wipe",
        "overlapping feathered radial clock wipe using GPU general reveal with a glowing optical edge",
    ),
    (
        "diamond-wipe",
        "overlapping feathered diamond optical wipe using GPU general reveal with a glowing edge",
    ),
    (
        "barn-wipe",
        "overlapping feathered barn-door optical wipe using GPU general reveal with a glowing edge",
    ),
    (
        "film-burn",
        "overlapping organic film-burn bloom with highlight roll-off exposure and halation spill directly on the beats",
    ),
    (
        "light-leak",
        "overlapping optical light-leak cloud bloom with warm exposure lift and halation spill directly on the beats",
    ),
    (
        "match-motion",
        "zero-frame velocity and scale continuity cut matching outgoing momentum directly into incoming motion",
    ),
];

/// The transition names, for messages.
pub fn transition_names() -> String {
    TRANSITIONS.map(|(name, _)| name).join(", ")
}

/// True when `name` is one of the Phase 2 overlapping optical cinema transitions.
pub(crate) fn is_optical_transition(name: &str) -> bool {
    matches!(
        name,
        "whip-pan"
            | "whip-zoom"
            | "whip-spin"
            | "subject-matte-wipe"
            | "clock-wipe"
            | "diamond-wipe"
            | "barn-wipe"
            | "film-burn"
            | "light-leak"
            | "match-motion"
    )
}

/// Seconds of overlap window across the cut boundary for `name` (0.0 for hard/non-overlapping).
pub(crate) fn optical_overlap_seconds(name: &str) -> f64 {
    match name {
        "whip-pan" | "whip-zoom" | "whip-spin" => 0.10,
        "subject-matte-wipe" | "clock-wipe" | "diamond-wipe" | "barn-wipe" => 0.14,
        "film-burn" | "light-leak" => 0.14,
        _ => 0.0,
    }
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

// Optical motion curves: sharp acceleration into the cut, smooth physical inertia settle out.
const OPT_ACCEL: [f64; 4] = [0.55, 0.0, 0.9, 0.2];
const OPT_INERTIA: [f64; 4] = [0.12, 0.86, 0.22, 1.0];
const OPT_SMOOTH: [f64; 4] = [0.4, 0.0, 0.2, 1.0];
const OPT_LINEAR: [f64; 4] = [0.0, 0.0, 1.0, 1.0];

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

fn push_animation(layer: &mut Object, id: &str, mut anim: Object) {
    anim.put("id", id);
    if !layer.contains_key("animations") {
        layer.put("animations", Value::Array(Vec::new()));
    }
    if let Some(Value::Array(list)) = layer.get_mut("animations") {
        list.retain(|existing| existing["id"] != id);
        list.push(Value::Object(anim));
    }
}

fn effect_anim(
    name: &str,
    effect_key: &str,
    window: (f64, f64),
    easing: [f64; 4],
    from: Value,
    to: Value,
    keep_still_off: bool,
) -> Object {
    let (start, duration) = window;
    let mut anim = Object::new();
    anim.put("name", name);
    anim.put("kind", "effect");
    anim.put("effect", effect_key);
    anim.put("start", round(start.max(0.0)));
    anim.put("duration", round(duration.max(0.01)));
    anim.put("easing", json!(easing));
    if !from.is_null() {
        anim.put("from", from);
    }
    anim.put("to", to);
    if keep_still_off {
        anim.put("keepStill", "off");
    }
    anim
}

fn hide_anim(start: f64) -> Object {
    let mut anim = Object::new();
    anim.put("name", "Hide");
    anim.put("kind", "hide");
    anim.put("start", round(start.max(0.0)));
    anim.put("duration", 0.001);
    anim
}

fn held_value(layer: &Object, key: &str) -> f64 {
    let hold = animations(layer).find(|animation| is_hold(animation));
    hold.and_then(|hold| hold.get("to")?.get(key)?.as_f64())
        .unwrap_or_else(|| layer.number(key))
}

fn trim_holds_before(outgoing: &mut [Object], earliest_exit: f64) {
    for hold in outgoing
        .iter_mut()
        .filter_map(|layer| animation_mut(layer, is_hold))
    {
        let (start, length) = (hold.number("start"), hold.number("duration"));
        if earliest_exit.is_finite() && start + length > earliest_exit - SETTLE {
            hold.put("duration", round((earliest_exit - SETTLE - start).max(0.1)));
        }
    }
}

fn rest_scales(layer: &Object) -> (f64, f64) {
    let sx = layer.get("scaleX").and_then(Value::as_f64).unwrap_or(1.0);
    let sy = layer.get("scaleY").and_then(Value::as_f64).unwrap_or(1.0);
    (sx, sy)
}

fn add_edge_fill(layer: &mut Object, id: &str, start: f64, duration: f64) {
    let fill = effect_anim(
        "Edge mirror",
        "edge-fill",
        (start, duration),
        OPT_LINEAR,
        json!({ "mode": "mirror", "extend": 0.5 }),
        json!({ "mode": "mirror", "extend": 0.5 }),
        true,
    );
    push_animation(layer, &format!("{id}.edge-fill"), fill);
}

fn add_chromatic_fringe(
    layer: &mut Object,
    id: &str,
    start: f64,
    duration: f64,
    from_amount: f64,
    to_amount: f64,
    direction: f64,
) {
    let shift = effect_anim(
        "Chromatic fringe",
        "rgb-shift",
        (start, duration),
        if to_amount > from_amount {
            OPT_ACCEL
        } else {
            OPT_INERTIA
        },
        json!({ "amount": round(from_amount), "direction": direction, "overflow": false }),
        json!({ "amount": round(to_amount), "direction": direction, "overflow": false }),
        true,
    );
    push_animation(layer, &format!("{id}.fringe"), shift);
}

fn subject_center_of(layers: &[Object], ctx: &Context) -> (f64, f64) {
    let pick = layers
        .iter()
        .find(|layer| matches!(layer.string("role"), "hero" | "headline"))
        .or_else(|| {
            layers
                .iter()
                .find(|layer| !matches!(layer.string("role"), "background" | "decor"))
        });
    let Some(layer) = pick else {
        return (0.5, 0.5);
    };
    let cx = (layer.number("x") + layer.number("width") * 0.5) / ctx.frame.width.max(1.0);
    let cy = (layer.number("y") + layer.number("height") * 0.5) / ctx.frame.height.max(1.0);
    (
        round_to(cx.clamp(0.25, 0.75), 3),
        round_to(cy.clamp(0.25, 0.75), 3),
    )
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
    let decor = layer.string("role") == "decor" && !is_text(layer);
    let (title, key, from, to) = if ctx.reduced || name == "mask-wipe" || decor {
        let (from, to) = (json!({"opacity": 1.0}), json!({"opacity": 0.0}));
        return animation("Fade out", "out", at - length, length, easing, from, to);
    } else if name == "push" {
        let x = held_value(layer, "x");
        (
            "Push out",
            "x",
            x,
            x - room(x, whole(ctx.frame.width * 0.1)),
        )
    } else {
        let y = held_value(layer, "y");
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
    trim_holds_before(outgoing, first);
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

/// Reduced-motion fallback for optical transitions: gentle overlapping cross-fade, zero blur/fringe.
fn apply_reduced_overlap(boundary: &mut Boundary) {
    let at = boundary.at;
    let overlap = 0.18;
    let out_start = (at - overlap).max(0.0);
    let out_end = at + overlap;
    for layer in boundary.outgoing.iter_mut() {
        let id = layer.string("id").to_string();
        let fade = animation(
            "Cross-fade out",
            "out",
            out_start,
            out_end - out_start,
            json!(OPT_SMOOTH),
            json!({ "opacity": 1.0 }),
            json!({ "opacity": 0.0 }),
        );
        push_animation(layer, &format!("{id}.out"), fade);
        push_animation(layer, &format!("{id}.hide"), hide_anim(out_end));
    }
    trim_holds_before(boundary.outgoing, out_start);
    let in_start = (at - overlap * 0.6).max(0.0);
    for layer in boundary.incoming.iter_mut() {
        let id = layer.string("id").to_string();
        let entrance = format!("{id}.in");
        if let Some(entering) = animation_mut(layer, |anim| anim.string("id") == entrance) {
            entering.put("start", round(in_start));
            entering.put("duration", round(overlap * 1.8));
            entering.put("easing", json!(OPT_SMOOTH));
            entering.put("from", json!({ "opacity": 0.0 }));
            entering.put("to", json!({ "opacity": 1.0 }));
        }
        let fade = format!("{id}.fade");
        if let Some(fade) = animation_mut(layer, |anim| anim.string("id") == fade) {
            fade.put("start", round(in_start));
        }
    }
}

/// Overlapping `whip-pan`, `whip-zoom`, or `whip-spin`: velocity-ramped blur + integrated
/// `edge-fill` mirror padding + subtle chromatic fringe + camera inertia carry across `at`.
fn apply_whip_optical(name: &str, ctx: &Context, boundary: &mut Boundary) {
    let at = boundary.at;
    let lead = 0.22;
    let overlap = optical_overlap_seconds(name);
    let settle = 0.28;
    let out_start = (at - lead).max(0.0);
    let out_end = at + overlap;
    let in_start = (at - overlap).max(0.0);
    let in_end = at + settle;
    let travel_x = whole(ctx.frame.width * 0.32).max(160.0);
    let smear_px = whole(ctx.frame.width * 0.14).max(60.0);

    for layer in boundary.outgoing.iter_mut() {
        let id = layer.string("id").to_string();
        let (sx, sy) = rest_scales(layer);
        let out_dur = (out_end - out_start).max(0.12);

        add_edge_fill(layer, &id, out_start, out_dur + 0.02);
        add_chromatic_fringe(
            layer,
            &id,
            out_start,
            (at - out_start).max(0.08),
            0.0,
            0.16,
            0.0,
        );

        match name {
            "whip-pan" => {
                let x = held_value(layer, "x");
                let move_out = animation(
                    "Whip pan out",
                    "out",
                    out_start,
                    out_dur,
                    json!(OPT_ACCEL),
                    json!({ "x": x, "opacity": 1.0 }),
                    json!({ "x": round(x - travel_x), "opacity": 0.0 }),
                );
                push_animation(layer, &format!("{id}.out"), move_out);
                let blur = effect_anim(
                    "Whip smear",
                    "directional-blur",
                    (out_start, (at - out_start).max(0.08)),
                    OPT_ACCEL,
                    json!({ "length": 0.0, "angle": 0.0 }),
                    json!({ "length": smear_px, "angle": 0.0 }),
                    false,
                );
                push_animation(layer, &format!("{id}.whip-blur"), blur);
            }
            "whip-zoom" => {
                let punch = 1.42;
                let zoom_out = animation(
                    "Whip zoom out",
                    "out",
                    out_start,
                    out_dur,
                    json!(OPT_ACCEL),
                    json!({ "scaleX": sx, "scaleY": sy, "opacity": 1.0 }),
                    json!({
                        "scaleX": round_to(sx * punch, 4),
                        "scaleY": round_to(sy * punch, 4),
                        "opacity": 0.0,
                    }),
                );
                push_animation(layer, &format!("{id}.out"), zoom_out);
                let blur = effect_anim(
                    "Whip zoom blur",
                    "zoom-blur",
                    (out_start, (at - out_start).max(0.08)),
                    OPT_ACCEL,
                    json!({ "amount": 0.0, "centerX": 0.5, "centerY": 0.5 }),
                    json!({ "amount": 0.65, "centerX": 0.5, "centerY": 0.5 }),
                    false,
                );
                push_animation(layer, &format!("{id}.whip-blur"), blur);
            }
            _ => {
                // whip-spin
                let rot = held_value(layer, "rotation");
                let spin_out = animation(
                    "Whip spin out",
                    "out",
                    out_start,
                    out_dur,
                    json!(OPT_ACCEL),
                    json!({ "rotation": rot, "scaleX": sx, "scaleY": sy, "opacity": 1.0 }),
                    json!({
                        "rotation": round(rot - 28.0),
                        "scaleX": round_to(sx * 1.12, 4),
                        "scaleY": round_to(sy * 1.12, 4),
                        "opacity": 0.0,
                    }),
                );
                push_animation(layer, &format!("{id}.out"), spin_out);
                let blur = effect_anim(
                    "Whip spin blur",
                    "spin-blur",
                    (out_start, (at - out_start).max(0.08)),
                    OPT_ACCEL,
                    json!({ "angle": 0.0, "centerX": 0.5, "centerY": 0.5 }),
                    json!({ "angle": 28.0, "centerX": 0.5, "centerY": 0.5 }),
                    false,
                );
                push_animation(layer, &format!("{id}.whip-blur"), blur);
            }
        }
        push_animation(layer, &format!("{id}.hide"), hide_anim(out_end));
    }
    trim_holds_before(boundary.outgoing, out_start);

    for layer in boundary.incoming.iter_mut() {
        let id = layer.string("id").to_string();
        let (x, rot) = (layer.number("x"), layer.number("rotation"));
        let (sx, sy) = rest_scales(layer);
        let in_dur = (in_end - in_start).max(0.16);
        let entrance = format!("{id}.in");

        add_edge_fill(layer, &id, in_start, in_dur + 0.02);
        add_chromatic_fringe(layer, &id, in_start, in_dur * 0.75, 0.16, 0.0, 0.0);

        let (title, from, to) = match name {
            "whip-pan" => (
                "Whip pan in",
                json!({ "x": round(x + travel_x), "opacity": 0.0 }),
                json!({ "x": x, "opacity": 1.0 }),
            ),
            "whip-zoom" => (
                "Whip zoom settle",
                json!({
                    "scaleX": round_to(sx * 1.28, 4),
                    "scaleY": round_to(sy * 1.28, 4),
                    "opacity": 0.0,
                }),
                json!({ "scaleX": sx, "scaleY": sy, "opacity": 1.0 }),
            ),
            _ => (
                "Whip spin settle",
                json!({
                    "rotation": round(rot + 26.0),
                    "scaleX": round_to(sx * 1.12, 4),
                    "scaleY": round_to(sy * 1.12, 4),
                    "opacity": 0.0,
                }),
                json!({ "rotation": rot, "scaleX": sx, "scaleY": sy, "opacity": 1.0 }),
            ),
        };
        if let Some(entering) =
            animation_mut(layer, |anim| anim.string("id") == entrance && !keeps(anim))
        {
            entering.put("name", title);
            entering.put("start", round(in_start));
            entering.put("duration", round(in_dur));
            entering.put("easing", json!(OPT_INERTIA));
            entering.put("unit", "layer");
            entering.put("stagger", 0.0);
            entering.remove("textClip");
            entering.put("from", from);
            entering.put("to", to);
        } else {
            let entry = animation(title, "in", in_start, in_dur, json!(OPT_INERTIA), from, to);
            push_animation(layer, &format!("{id}.whip-in"), entry);
        }
        let fade = format!("{id}.fade");
        if let Some(fade) = animation_mut(layer, |anim| anim.string("id") == fade) {
            fade.put("start", round(in_start));
        }

        let clear_blur = match name {
            "whip-pan" => effect_anim(
                "Whip smear clears",
                "directional-blur",
                (in_start, in_dur * 0.85),
                OPT_INERTIA,
                json!({ "length": smear_px, "angle": 0.0 }),
                json!({ "length": 0.0, "angle": 0.0 }),
                false,
            ),
            "whip-zoom" => effect_anim(
                "Whip zoom blur clears",
                "zoom-blur",
                (in_start, in_dur * 0.85),
                OPT_INERTIA,
                json!({ "amount": 0.52, "centerX": 0.5, "centerY": 0.5 }),
                json!({ "amount": 0.0, "centerX": 0.5, "centerY": 0.5 }),
                false,
            ),
            _ => effect_anim(
                "Whip spin blur clears",
                "spin-blur",
                (in_start, in_dur * 0.85),
                OPT_INERTIA,
                json!({ "angle": 24.0, "centerX": 0.5, "centerY": 0.5 }),
                json!({ "angle": 0.0, "centerX": 0.5, "centerY": 0.5 }),
                false,
            ),
        };
        push_animation(layer, &format!("{id}.whip-blur"), clear_blur);
    }
}

/// Feathered GPU general optical wipes (`subject-matte-wipe`, `clock-wipe`, `diamond-wipe`,
/// `barn-wipe`): zero opaque cover rectangles; outgoing and incoming overlap with glowing edge.
fn apply_optical_wipe(name: &str, ctx: &Context, boundary: &mut Boundary) {
    let at = boundary.at;
    let overlap = optical_overlap_seconds(name);
    let in_start = (at - overlap).max(0.0);
    let wipe_dur = 0.48;
    let wipe_end = in_start + wipe_dur;
    let (shape, softness, angle) = match name {
        "clock-wipe" => ("clock", 14.0, Some(-90.0)),
        "diamond-wipe" => ("diamond", 16.0, None),
        "barn-wipe" => ("barn", 14.0, None),
        _ => ("iris", 18.0, None),
    };
    let (cx, cy) = if name == "subject-matte-wipe" {
        subject_center_of(boundary.incoming, ctx)
    } else {
        (0.5, 0.5)
    };
    let edge_color = ctx.style.paint("accent");
    let edge_width = whole(ctx.frame.width * 0.012).max(10.0);

    // Outgoing stays visible while the wipe sweeps across, with a gentle depth push before hiding.
    let out_fade_start = (at + overlap * 0.5).max(in_start + wipe_dur * 0.45);
    let out_fade_dur = (wipe_end - out_fade_start).max(0.14);
    for layer in boundary.outgoing.iter_mut() {
        let id = layer.string("id").to_string();
        let (sx, sy) = rest_scales(layer);
        let exit = animation(
            "Matte handoff out",
            "out",
            out_fade_start,
            out_fade_dur,
            json!(OPT_SMOOTH),
            json!({ "opacity": 1.0, "scaleX": sx, "scaleY": sy }),
            json!({
                "opacity": 0.0,
                "scaleX": round_to(sx * 1.04, 4),
                "scaleY": round_to(sy * 1.04, 4),
            }),
        );
        push_animation(layer, &format!("{id}.out"), exit);
        push_animation(layer, &format!("{id}.hide"), hide_anim(wipe_end + 0.02));
    }
    trim_holds_before(boundary.outgoing, out_fade_start);

    let reveal_state = |progress: f64| {
        let mut obj = json!({
            "shape": shape,
            "direction": "right",
            "progress": progress,
            "softness": softness,
            "centerX": cx,
            "centerY": cy,
            "edgeColor": edge_color,
            "edgeWidth": edge_width,
        });
        if let Some(deg) = angle {
            obj["angle"] = json!(deg);
        }
        json!({ "reveal": obj })
    };

    for layer in boundary.incoming.iter_mut() {
        let id = layer.string("id").to_string();
        let (sx, sy) = rest_scales(layer);
        let entrance = format!("{id}.in");
        if let Some(entering) =
            animation_mut(layer, |anim| anim.string("id") == entrance && !keeps(anim))
        {
            entering.put("name", "Optical wipe in");
            entering.put("start", round(in_start));
            entering.put("duration", round(wipe_dur));
            entering.put("easing", json!(OPT_INERTIA));
            entering.put("unit", "layer");
            entering.put("stagger", 0.0);
            entering.remove("textClip");
            entering.put("from", reveal_state(0.0));
            entering.put("to", reveal_state(1.0));
        } else {
            let wipe_in = animation(
                "Optical wipe in",
                "in",
                in_start,
                wipe_dur,
                json!(OPT_INERTIA),
                reveal_state(0.0),
                reveal_state(1.0),
            );
            push_animation(layer, &format!("{id}.optical-wipe"), wipe_in);
        }
        let fade = format!("{id}.fade");
        if let Some(fade) = animation_mut(layer, |anim| anim.string("id") == fade) {
            fade.put("start", round(in_start));
        }
        if name == "subject-matte-wipe" {
            let depth = animation(
                "Subject depth handoff",
                "custom",
                in_start,
                wipe_dur,
                json!(OPT_INERTIA),
                json!({ "scaleX": round_to(sx * 1.06, 4), "scaleY": round_to(sy * 1.06, 4) }),
                json!({ "scaleX": sx, "scaleY": sy }),
            );
            push_animation(layer, &format!("{id}.matte-depth"), depth);
        }
    }
}

/// Overlapping optical `film-burn` / `light-leak`: uses GPU `film-burn` / `light-leaks`,
/// `color-grade` highlight roll-off exposure, and `glow` halation spill directly on beats.
/// Emits zero flat colored rectangles.
fn apply_optical_bloom(name: &str, ctx: &Context, boundary: &mut Boundary) {
    let at = boundary.at;
    let overlap = optical_overlap_seconds(name);
    let rise_start = (at - 0.24).max(0.0);
    let out_end = at + overlap;
    let in_start = (at - overlap).max(0.0);
    let fall_end = at + 0.30;
    let is_burn = name == "film-burn";
    let accent = ctx.style.paint("accent");
    let warm_hot = "#FFE8B6";
    let warm_mid = if is_burn { "#FF6A13" } else { accent };
    let warm_deep = "#8C1406";
    let glow_radius = whole(ctx.frame.height * 0.024).max(8.0);

    for layer in boundary.outgoing.iter_mut() {
        let id = layer.string("id").to_string();
        let rise_dur = (at - rise_start).max(0.08);
        let burn_out = if is_burn {
            effect_anim(
                "Film burn up",
                "film-burn",
                (rise_start, out_end - rise_start),
                OPT_ACCEL,
                json!({
                    "amount": 0.0, "edge": "left", "reach": 0.55, "scale": 1.0,
                    "speed": 0.65, "deep": warm_deep, "mid": warm_mid, "hot": warm_hot, "blend": "screen"
                }),
                json!({
                    "amount": 0.85, "edge": "left", "reach": 0.65, "scale": 1.0,
                    "speed": 0.65, "deep": warm_deep, "mid": warm_mid, "hot": warm_hot, "blend": "screen"
                }),
                true,
            )
        } else {
            effect_anim(
                "Light leak up",
                "light-leaks",
                (rise_start, out_end - rise_start),
                OPT_ACCEL,
                json!({
                    "count": 4, "size": 1100, "speed": 65, "direction": 90,
                    "turbulence": 65, "color": warm_mid, "color2": warm_hot, "opacity": 0.0, "flicker": 0.25
                }),
                json!({
                    "count": 4, "size": 1100, "speed": 65, "direction": 90,
                    "turbulence": 65, "color": warm_mid, "color2": warm_hot, "opacity": 0.85, "flicker": 0.25
                }),
                true,
            )
        };
        push_animation(layer, &format!("{id}.bloom-fx"), burn_out);

        let grade_up = effect_anim(
            "Exposure bloom up",
            "color-grade",
            (rise_start, rise_dur),
            OPT_ACCEL,
            json!({ "stops": 0.0, "shoulder": 1.0, "saturation": 1.0 }),
            json!({ "stops": 1.5, "shoulder": 1.0, "saturation": 1.28 }),
            true,
        );
        push_animation(layer, &format!("{id}.bloom-grade"), grade_up);

        let halation_up = effect_anim(
            "Halation bloom up",
            "glow",
            (rise_start, rise_dur),
            OPT_ACCEL,
            json!({
                "strength": 0.0, "radius": glow_radius, "passes": 2,
                "threshold": 0.65, "softness": 0.4, "color": warm_mid, "colorMix": 0.55, "mode": "spill"
            }),
            json!({
                "strength": 0.55, "radius": glow_radius, "passes": 2,
                "threshold": 0.65, "softness": 0.4, "color": warm_mid, "colorMix": 0.55, "mode": "spill"
            }),
            true,
        );
        push_animation(layer, &format!("{id}.bloom-glow"), halation_up);

        let dissolve_out = animation(
            "Optical bloom out",
            "out",
            (at - overlap * 0.5).max(0.0),
            overlap * 1.5,
            json!(OPT_SMOOTH),
            json!({ "opacity": 1.0 }),
            json!({ "opacity": 0.0 }),
        );
        push_animation(layer, &format!("{id}.out"), dissolve_out);
        push_animation(layer, &format!("{id}.hide"), hide_anim(out_end));
    }
    trim_holds_before(boundary.outgoing, rise_start);

    for layer in boundary.incoming.iter_mut() {
        let id = layer.string("id").to_string();
        let fall_dur = (fall_end - in_start).max(0.18);
        let entrance = format!("{id}.in");
        if let Some(entering) =
            animation_mut(layer, |anim| anim.string("id") == entrance && !keeps(anim))
        {
            entering.put("name", "Optical bloom in");
            entering.put("start", round(in_start));
            entering.put("duration", round(overlap * 1.8));
            entering.put("easing", json!(OPT_SMOOTH));
            entering.put("from", json!({ "opacity": 0.0 }));
            entering.put("to", json!({ "opacity": 1.0 }));
        }
        let fade = format!("{id}.fade");
        if let Some(fade) = animation_mut(layer, |anim| anim.string("id") == fade) {
            fade.put("start", round(in_start));
        }

        let burn_in = if is_burn {
            effect_anim(
                "Film burn settles",
                "film-burn",
                (in_start, fall_dur),
                OPT_INERTIA,
                json!({
                    "amount": 0.8, "edge": "right", "reach": 0.6, "scale": 1.0,
                    "speed": 0.65, "deep": warm_deep, "mid": warm_mid, "hot": warm_hot, "blend": "screen"
                }),
                json!({
                    "amount": 0.0, "edge": "right", "reach": 0.4, "scale": 1.0,
                    "speed": 0.65, "deep": warm_deep, "mid": warm_mid, "hot": warm_hot, "blend": "screen"
                }),
                true,
            )
        } else {
            effect_anim(
                "Light leak settles",
                "light-leaks",
                (in_start, fall_dur),
                OPT_INERTIA,
                json!({
                    "count": 4, "size": 1100, "speed": 65, "direction": 270,
                    "turbulence": 65, "color": warm_mid, "color2": warm_hot, "opacity": 0.8, "flicker": 0.25
                }),
                json!({
                    "count": 4, "size": 1100, "speed": 65, "direction": 270,
                    "turbulence": 65, "color": warm_mid, "color2": warm_hot, "opacity": 0.0, "flicker": 0.25
                }),
                true,
            )
        };
        push_animation(layer, &format!("{id}.bloom-fx"), burn_in);

        let grade_down = effect_anim(
            "Exposure bloom settles",
            "color-grade",
            (in_start, fall_dur),
            OPT_INERTIA,
            json!({ "stops": 1.5, "shoulder": 1.0, "saturation": 1.28 }),
            json!({ "stops": 0.0, "shoulder": 1.0, "saturation": 1.0 }),
            true,
        );
        push_animation(layer, &format!("{id}.bloom-grade"), grade_down);

        let halation_down = effect_anim(
            "Halation bloom settles",
            "glow",
            (in_start, fall_dur),
            OPT_INERTIA,
            json!({
                "strength": 0.55, "radius": glow_radius, "passes": 2,
                "threshold": 0.65, "softness": 0.4, "color": warm_mid, "colorMix": 0.55, "mode": "spill"
            }),
            json!({
                "strength": 0.0, "radius": glow_radius, "passes": 2,
                "threshold": 0.65, "softness": 0.4, "color": warm_mid, "colorMix": 0.55, "mode": "spill"
            }),
            true,
        );
        push_animation(layer, &format!("{id}.bloom-glow"), halation_down);
    }
}

/// Zero-frame velocity and scale-continuity invisible cut at `at`: outgoing accelerates cleanly
/// into `at` with no opacity dip and hides at `at`; incoming begins AT `at` with matched upward
/// velocity and scale momentum and decelerates smoothly into rest.
fn apply_match_motion(ctx: &Context, boundary: &mut Boundary) {
    let at = boundary.at;
    let lead = 0.20;
    let settle = 0.30;
    let out_start = (at - lead).max(0.0);
    let out_dur = (at - out_start).max(0.08);
    let travel_y = whole(ctx.frame.height * 0.07).max(40.0);

    for layer in boundary.outgoing.iter_mut() {
        let id = layer.string("id").to_string();
        let y = held_value(layer, "y");
        let (sx, sy) = rest_scales(layer);
        let carry_out = animation(
            "Match motion out",
            "out",
            out_start,
            out_dur,
            json!(OPT_ACCEL),
            json!({ "y": y, "scaleX": sx, "scaleY": sy }),
            json!({
                "y": round(y - room(y, travel_y)),
                "scaleX": round_to(sx * 1.07, 4),
                "scaleY": round_to(sy * 1.07, 4),
            }),
        );
        push_animation(layer, &format!("{id}.out"), carry_out);
        push_animation(layer, &format!("{id}.hide"), hide_anim(at));
    }
    trim_holds_before(boundary.outgoing, out_start);

    for layer in boundary.incoming.iter_mut() {
        let id = layer.string("id").to_string();
        let y = layer.number("y");
        let down = ctx.frame.height - (y + layer.number("height"));
        let shift = room(down, travel_y);
        let (sx, sy) = rest_scales(layer);
        let entrance = format!("{id}.in");
        let from = json!({
            "y": round(y + shift),
            "scaleX": round_to(sx * 0.93, 4),
            "scaleY": round_to(sy * 0.93, 4),
            "opacity": 1.0,
        });
        let to = json!({ "y": y, "scaleX": sx, "scaleY": sy, "opacity": 1.0 });
        if let Some(entering) =
            animation_mut(layer, |anim| anim.string("id") == entrance && !keeps(anim))
        {
            entering.put("name", "Match motion in");
            entering.put("start", round(at));
            entering.put("duration", round(settle));
            entering.put("easing", json!(OPT_INERTIA));
            entering.put("unit", "layer");
            entering.put("stagger", 0.0);
            entering.remove("textClip");
            entering.put("from", from);
            entering.put("to", to);
        } else {
            let carry_in = animation(
                "Match motion in",
                "in",
                at,
                settle,
                json!(OPT_INERTIA),
                from,
                to,
            );
            push_animation(layer, &format!("{id}.match-in"), carry_in);
        }
        let fade = format!("{id}.fade");
        if let Some(fade) = animation_mut(layer, |anim| anim.string("id") == fade) {
            fade.put("start", round(at));
            fade.put("duration", 0.02);
        }
    }
}

/// Applies the transition called `name`. Returns any new layers that go on top (legacy
/// `mask-wipe` bar; optical transitions operate directly on beat layers with zero flat rectangles).
pub fn apply_transition(
    name: &str,
    ctx: &Context,
    mut boundary: Boundary,
) -> Result<Vec<Object>, BlocksError> {
    if !TRANSITIONS.iter().any(|(known, _)| *known == name) {
        return Err(ctx.error(format!(
            "Unknown transition \"{name}\". Transitions: {}.",
            transition_names()
        )));
    }
    if is_optical_transition(name) {
        if ctx.reduced {
            apply_reduced_overlap(&mut boundary);
            return Ok(Vec::new());
        }
        match name {
            "whip-pan" | "whip-zoom" | "whip-spin" => apply_whip_optical(name, ctx, &mut boundary),
            "subject-matte-wipe" | "clock-wipe" | "diamond-wipe" | "barn-wipe" => {
                apply_optical_wipe(name, ctx, &mut boundary);
            }
            "film-burn" | "light-leak" => apply_optical_bloom(name, ctx, &mut boundary),
            "match-motion" => apply_match_motion(ctx, &mut boundary),
            _ => {}
        }
        return Ok(Vec::new());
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
