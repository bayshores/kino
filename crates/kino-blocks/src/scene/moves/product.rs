//! Product set pieces: window-punch-in, lift-focus and card-into-device. Timings and curves follow
//! measured reference edits: entrances do most of their travel in the first 0.2 s and settle
//! (expo-out), dims and blurs ease in and out, holds keep a slow push.
use super::fields::Input;
use super::kit::{
    DRIFT, FADE, FLY, LEAVE, Point, SETTLE, WHIP, center_of, effect, entering, hide, motion, point,
    span, with,
};
use super::runner::{Behavior, Ctx, Finish, Part, Place, refuse};
use super::stream::{Target, animate_on};
use crate::BlocksError;
use crate::formats::RectBox;
use crate::scene::values::{Fields, Object, create_layer, object, round, round_to, whole};
use kino_schema::LayerType;
use serde_json::{Value, json};

/// Where a layer sits and how big it is drawn: its corner and its scales about its center.
#[derive(Debug, Clone, Copy)]
struct Pose {
    x: f64,
    y: f64,
    scale_x: f64,
    scale_y: f64,
}

impl Pose {
    fn json(self) -> Value {
        json!({ "x": self.x, "y": self.y, "scaleX": self.scale_x, "scaleY": self.scale_y })
    }

    /// The pose with more fields beside it (such as an opacity).
    fn with(self, more: Value) -> Value {
        let mut fields = object(more);
        fields.extend(object(self.json()));
        Value::Object(fields)
    }
}

/// A box of `width` by `height`, scaled about its center so that its center lands on `center`.
fn centered(width: f64, height: f64, center: Point, scale: f64) -> Pose {
    Pose {
        x: round_to(center.x - width / 2.0, 1),
        y: round_to(center.y - height / 2.0, 1),
        scale_x: round_to(scale, 4),
        scale_y: round_to(scale, 4),
    }
}

fn frame_center(ctx: &Ctx) -> Point {
    point(ctx.frame.width / 2.0, ctx.frame.height / 2.0)
}

fn no_shadow() -> Value {
    json!({ "color": "#00000000", "x": 0.0, "y": 0.0, "blur": 0.0 })
}

/// The shadow the study measured (0 30 px 80 px at 50% at 1080p), in a layer's own pixels when it
/// is drawn at `scale` (a shadow scales with its layer).
fn soft_shadow(ctx: &Ctx, scale: f64, strength: f64) -> Value {
    json!({
        "color": format!("#000000{:02X}", whole(strength * 255.0) as u32),
        "x": 0.0,
        "y": round_to(30.0 * ctx.style.scale / scale, 1),
        "blur": round_to(80.0 * ctx.style.scale / scale, 1),
    })
}

/// A layer's own shadow, or none.
fn shadow_of(layer: &Object) -> Value {
    match layer.get("shadow") {
        Some(shadow) if !shadow.is_null() => shadow.clone(),
        _ => no_shadow(),
    }
}

fn type_of(layer: &Object) -> Result<LayerType, BlocksError> {
    serde_json::from_value(json!(layer.string("type")))
        .map_err(|error| BlocksError::InvalidInput(error.to_string()))
}

// ---- window-punch-in ----------------------------------------------------------------------
// The window grows from about 60% to 92% of the frame's width: most of the growth in the first
// 0.2 s, settled by 0.8 s, then a slow push of 2% a second. With beats it steps instead (about
// 1.5x a step, one on each beat). The accent glow is off unless asked for.

const PUNCH: f64 = 0.8;
const STEP: f64 = 0.45;

pub const WINDOW_PUNCH_IN: Behavior = Behavior::new(window_punch_in);

/// One grow of the window, from where it was to where it goes.
struct Grow {
    name: String,
    start: f64,
    duration: f64,
    from: Pose,
    to: Pose,
}

/// The start and the beats, in order, each far enough from the one before and inside the move.
fn hits_of(ctx: &Ctx, input: &Object) -> Result<Vec<f64>, BlocksError> {
    let mut beats = input.amounts("beats").unwrap_or_default();
    beats.sort_by(f64::total_cmp);
    let hits: Vec<f64> = std::iter::once(ctx.start).chain(beats).collect();
    for (index, pair) in hits.windows(2).enumerate() {
        let (before, hit) = (pair[0], pair[1]);
        if hit - before < 0.3 {
            return refuse(format!(
                "window-punch-in: beats at {before} and {hit} s are closer than 0.3 s."
            ));
        }
        if hit > ctx.end - 0.3 {
            return refuse(format!(
                "window-punch-in: the beat at {hit} s is past the move's end ({} s); give a longer dur.",
                ctx.end
            ));
        }
        let _ = index;
    }
    Ok(hits)
}

/// One grow, or a step on each hit: equal ratios from the first size to the last.
fn grows_of(ctx: &Ctx, hits: &[f64], first: Pose, last: f64, size: (f64, f64)) -> Vec<Grow> {
    let middle = frame_center(ctx);
    let end = centered(size.0, size.1, middle, last);
    let mut grows: Vec<Grow> = Vec::new();
    for (index, time) in hits.iter().enumerate() {
        let share = if hits.len() == 1 {
            1.0
        } else {
            (index + 1) as f64 / hits.len() as f64
        };
        let to = if index == hits.len() - 1 {
            end
        } else {
            let scale = first.scale_x * (last / first.scale_x).powf(share);
            centered(size.0, size.1, middle, scale)
        };
        let next = hits.get(index + 1).copied().unwrap_or(ctx.end);
        let (name, duration) = if hits.len() == 1 {
            ("punch".to_string(), PUNCH)
        } else {
            (format!("step{}", index + 1), STEP.min(next - time - 0.05))
        };
        let from = grows.last().map_or(first, |before| before.to);
        grows.push(Grow {
            name,
            start: *time,
            duration,
            from,
            to,
        });
    }
    grows
}

/// The rounded corners and soft shadow the window gets, animated in; the radius when it has one.
fn frame_it(ctx: &mut Ctx, layer: &Object, last: f64) -> (Value, Option<f64>) {
    let rounds = matches!(layer.string("type"), "image" | "video" | "rectangle");
    let radius = rounds.then(|| {
        let corners = whole(0.015 * ctx.frame.width / last);
        layer.number("radius").max(corners)
    });
    let mut from = object(json!({ "shadow": shadow_of(layer) }));
    let mut to = object(json!({ "shadow": soft_shadow(ctx, last, 0.5) }));
    if let Some(radius) = radius {
        from.insert("radius".into(), json!(layer.number("radius")));
        to.insert("radius".into(), json!(radius));
    }
    let frame = motion(
        "Corners and shadow",
        span(ctx.start, 0.3),
        FADE,
        Value::Object(from),
        Value::Object(to.clone()),
    );
    ctx.animate_layer(layer, "layer", "frame", frame);
    (Value::Object(to), radius)
}

fn window_punch_in(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let layer = ctx.named("layer")?;
    let id = layer.string("id");
    let state = ctx.state_at(id, ctx.start)?;
    let hits = hits_of(ctx, input)?;
    let size = input.amount("size").unwrap_or(0.92);
    let from = input
        .amount("from")
        .unwrap_or(if hits.len() > 1 { size / 3.0 } else { 0.6 });
    if from >= size {
        return refuse(format!(
            "window-punch-in: from ({from}) must be smaller than size ({size})."
        ));
    }
    // The scale at which the window is `share` of the frame's width (or of its height, for a tall one).
    let frame = ctx.frame;
    let fit =
        |share: f64| (frame.width * share / state.width).min(frame.height * share / state.height);
    let last = fit(size);
    let middle = frame_center(ctx);
    let end = centered(state.width, state.height, middle, last);
    let (_, radius) = frame_it(ctx, layer, last);
    // It appears with the punch unless it is on screen already (then it grows from where it is).
    let shown = ctx.start > 0.05 && ctx.shown_at(id, ctx.start - 0.05);
    let opacity = state.opacity;
    if ctx.reduced {
        if shown {
            let now = Pose {
                x: state.x,
                y: state.y,
                scale_x: state.scale_x,
                scale_y: state.scale_y,
            };
            let settle = motion(
                "Settle",
                span(ctx.start, 0.6),
                DRIFT,
                now.json(),
                end.json(),
            );
            ctx.animate_layer(layer, "layer", "settle", settle);
        } else {
            let fade = entering(
                "Fade in",
                span(ctx.start, 0.5),
                FADE,
                end.with(json!({ "opacity": 0.0 })),
                end.with(json!({ "opacity": opacity })),
            );
            ctx.animate_layer(layer, "layer", "in", fade);
        }
        return Ok(Finish {
            tags: Some(vec!["screen-zoom".into()]),
            ..Finish::at(ctx.end)
        });
    }
    if !shown {
        let fade = entering(
            "Fade in",
            span(ctx.start, 0.15),
            FADE,
            json!({ "opacity": 0.0 }),
            json!({ "opacity": opacity }),
        );
        ctx.animate_layer(layer, "layer", "in", fade);
    }
    // On screen and smaller than the end size: it grows from where it is. As big already: it
    // starts again small (a cut), so the move is still a punch in.
    let grows = shown && state.scale_x < last * 0.95;
    if shown && !grows {
        ctx.note(format!(
            "{id} is on screen as big before; it cuts to {}% and punches in (start the move when it first shows to avoid the cut)",
            whole(from * 100.0)
        ));
    }
    let first = if grows {
        Pose {
            x: state.x,
            y: state.y,
            scale_x: state.scale_x,
            scale_y: state.scale_y,
        }
    } else {
        centered(state.width, state.height, middle, fit(from))
    };
    let steps = grows_of(ctx, &hits, first, last, (state.width, state.height));
    let settled = steps
        .last()
        .map_or(ctx.start, |step| step.start + step.duration);
    // Then a slow push, 2% a second, about the center, until the move ends.
    let push =
        (ctx.end - settled >= 0.5).then(|| round_to(last * (1.0 + 0.02 * (ctx.end - settled)), 4));
    let glow = input.amount("glow").unwrap_or(0.0);
    let halo =
        (glow > 0.0).then(|| add_glow(ctx, layer, (state.width, state.height), radius, last));
    let targets: Vec<Target> = std::iter::once(Target::Scene(layer))
        .chain(halo.map(Target::Made))
        .collect();
    for target in targets {
        for step in &steps {
            let name = if step.name == "punch" {
                "Punch in"
            } else {
                "Step in"
            };
            let grow = motion(
                name,
                span(step.start, step.duration),
                SETTLE,
                step.from.json(),
                step.to.json(),
            );
            animate_on(ctx, target, "layer", &step.name, grow);
        }
        if let Some(push) = push {
            let slow = motion(
                "Slow push",
                span(settled, ctx.end - settled),
                DRIFT,
                json!({ "scaleX": last, "scaleY": last }),
                json!({ "scaleX": push, "scaleY": push }),
            );
            animate_on(ctx, target, "layer", "push", slow);
        }
    }
    // The glow switches on at the punch's peak speed (40% into its first move) over 0.15 s.
    if let (Some(halo), Some(first)) = (halo, steps.first()) {
        let on = motion(
            "Glow on",
            span(ctx.start + first.duration * 0.4, 0.15),
            FADE,
            json!({ "opacity": 0.0 }),
            json!({ "opacity": round(0.7 * glow) }),
        );
        ctx.animate(halo, "on", on);
    }
    if push.is_none() {
        ctx.note("no slow push: the move ends as the window settles");
    }
    Ok(Finish::at(ctx.end))
}

/// The accent glow behind the window.
fn add_glow(
    ctx: &mut Ctx,
    layer: &Object,
    size: (f64, f64),
    radius: Option<f64>,
    last: f64,
) -> Part {
    let glow = create_layer(
        LayerType::Rectangle,
        json!({
            "name": "Glow", "x": layer.number("x"), "y": layer.number("y"),
            "width": size.0, "height": size.1, "radius": radius.unwrap_or(0.0),
            "fill": ctx.style.paint("accent"), "blur": whole(70.0 * ctx.style.scale / last),
            "opacity": 0.0, "role": "decor", "allowOverlap": true,
        }),
    );
    ctx.add_at("glow", glow, Place::below(layer), None)
}

// ---- lift-focus ---------------------------------------------------------------------------
// The detail grows out of its place to about a third of the frame's width at the center in 0.6 s
// (expo-out) while everything behind it dims to a quarter and blurs about 11 px over 1 s
// (in-out); it pushes in slowly while it is up, and at the end everything goes back.

const GROW: f64 = 0.6;
const DIM: f64 = 1.0;
/// A picture is never drawn past about this many times its file's pixels (it would look soft).
const SHARP: f64 = 1.9;
const BACK: f64 = 0.6;

pub const LIFT_FOCUS: Behavior = Behavior::new(lift_focus);

/// The detail on screen when the move starts: the layer, where it is drawn, and the part of it
/// that is lifted.
struct Detail<'a> {
    source: &'a Object,
    /// The layer itself is lifted (not a copy of a part of it).
    own: bool,
    place: RectBox,
    region: RectBox,
    grow: f64,
}

fn percent_of(area: RectBox, [x, y, width, height]: [f64; 4]) -> RectBox {
    RectBox::new(
        area.x + area.width * x / 100.0,
        area.y + area.height * y / 100.0,
        area.width * width / 100.0,
        area.height * height / 100.0,
    )
}

/// What the detail field names, how big it is now and how far it grows.
fn detail_of<'a>(ctx: &mut Ctx<'a>, input: &Object) -> Result<Detail<'a>, BlocksError> {
    let spec = input.get("detail").cloned().map(object).unwrap_or_default();
    let rect = spec.rect("rect");
    let inside = ctx.inside(spec.text("layer").unwrap_or_default(), "detail")?;
    let source = inside.layer;
    if source.string("type") == "audio" {
        return ctx.refuse("detail: give a layer that is drawn.");
    }
    let nested = source
        .get("parentId")
        .is_some_and(|parent| !parent.is_null());
    let own = rect.is_none() && !nested;
    if !own && source.string("type") == "group" {
        return ctx.refuse("detail: a part of a group cannot be copied; give a layer inside it (a picture, video or shape) or the whole group without rect.");
    }
    let holder = ctx.layer(inside.top, "detail")?;
    // Where the detail is on screen when the move starts.
    let place = if nested {
        let at = ctx.box_at(holder.string("id"), ctx.start)?;
        let scale = at.width / holder.number("width");
        RectBox::new(
            at.x + inside.area.x * scale,
            at.y + inside.area.y * scale,
            source.number("width") * scale,
            source.number("height") * scale,
        )
    } else {
        ctx.box_at(source.string("id"), ctx.start)?
    };
    let region = percent_of(place, rect.unwrap_or([0.0, 0.0, 100.0, 100.0]));
    let grow = grow_of(ctx, input, source, place, region);
    Ok(Detail {
        source,
        own,
        place,
        region,
        grow,
    })
}

/// How many times the detail grows, with notes when it cannot grow as much as asked.
fn grow_of(ctx: &mut Ctx, input: &Object, source: &Object, place: RectBox, region: RectBox) -> f64 {
    let frame = ctx.frame;
    let size = input
        .amount("size")
        .unwrap_or(if frame.portrait() { 0.6 } else { 0.3 });
    let mut grow = (frame.width * size / region.width).min(frame.height * 0.6 / region.height);
    // A detail that is big already still lifts a little, never shrinks (and stays inside the frame).
    if grow < 1.1 {
        grow = 1.0_f64.max(
            1.1_f64
                .min(frame.width * 0.95 / region.width)
                .min(frame.height * 0.95 / region.height),
        );
    }
    let file = (source.string("type") == "image")
        .then(|| ctx.picture(source.string("src")).ok())
        .flatten();
    if let Some(file) = file {
        let drawn = (place.width / file.width).max(place.height / file.height);
        let most = 1.0_f64.max(SHARP / drawn);
        if grow > most {
            ctx.note(format!(
                "grows only {}x: {}'s file is {}x{} and would look soft bigger",
                round_to(most, 2),
                source.string("id"),
                file.width,
                file.height
            ));
            grow = most;
        }
    }
    if grow < 1.15 {
        ctx.note(format!(
            "the detail is already {}% of the frame's width; it grows only {}x",
            whole(100.0 * region.width / frame.width),
            round_to(grow, 2)
        ));
    }
    grow
}

/// A dark veil fades over everything behind the detail and each layer behind it softens.
fn dim_behind(ctx: &mut Ctx, detail: &Detail) -> Result<(), BlocksError> {
    let (source, exit_at) = (detail.source, ctx.end - BACK);
    let behind: Vec<&Object> = ctx
        .top_layers()
        .into_iter()
        .filter(|layer| !detail.own || layer.string("id") != source.string("id"))
        .filter(|layer| ctx.shown_at(layer.string("id"), ctx.start))
        .collect();
    let topmost = ctx.top_layers().last().copied();
    if let Some(top) = topmost.filter(|top| detail.own && top.string("id") != source.string("id")) {
        ctx.raise(source.string("id"), top.string("id"));
    }
    let place = if detail.own {
        Place::below(source)
    } else {
        Place::Top
    };
    let veil = create_layer(
        LayerType::Rectangle,
        json!({ "name": "Dim", "x": 0.0, "y": 0.0, "width": ctx.frame.width, "height": ctx.frame.height,
            "fill": "#0B0B0C", "opacity": 0.0, "role": "decor", "allowOverlap": true }),
    );
    let veil = ctx.add_at("dim", veil, place, None);
    let dim = motion(
        "Dim",
        span(ctx.start, DIM),
        WHIP,
        json!({ "opacity": 0.0 }),
        json!({ "opacity": 0.75 }),
    );
    ctx.animate(veil, "in", dim);
    let undim = motion(
        "Undim",
        span(exit_at, BACK),
        WHIP,
        json!({ "opacity": 0.75 }),
        json!({ "opacity": 0.0 }),
    );
    ctx.animate(veil, "out", undim);
    ctx.animate(veil, "hide", hide(ctx.end));
    if !ctx.reduced {
        let soft = whole(11.0 * ctx.style.scale);
        for (index, layer) in behind.into_iter().enumerate() {
            soften(ctx, layer, &format!("back{}", index + 1), soft)?;
        }
    }
    Ok(())
}

/// One layer behind the detail blurs while the detail is up.
fn soften(ctx: &mut Ctx, layer: &Object, role: &str, soft: f64) -> Result<(), BlocksError> {
    let rest = layer.number("blur");
    let exit_at = ctx.end - BACK;
    let blur = motion(
        "Soften",
        span(ctx.start, DIM),
        WHIP,
        json!({ "blur": rest }),
        json!({ "blur": rest + soft }),
    );
    ctx.animate_layer(layer, role, "soften", blur);
    let sharp = motion(
        "Sharpen",
        span(exit_at, BACK),
        WHIP,
        json!({ "blur": rest + soft }),
        json!({ "blur": rest }),
    );
    ctx.animate_layer(layer, role, "sharpen", sharp);
    // A picture that fills the frame (as drawn now) mirrors past its edges while soft, so no rim shows.
    if ctx.covers_frame_at(layer.string("id"), ctx.start)? {
        let edges = effect(
            "Edge fill",
            "edge-fill",
            span(ctx.start, ctx.duration),
            DRIFT,
            Value::Null,
            json!({ "mode": "mirror", "extend": 0.25 }),
        );
        ctx.animate_layer(layer, role, "edges", with(edges, "keepStill", "off"));
    }
    Ok(())
}

/// What lifts: the layer or the card that carries a copy of its part, where it starts and how big
/// it is.
struct Lifted<'a> {
    targets: Vec<(Target<'a>, &'static str)>,
    width: f64,
    height: f64,
    from: Pose,
}

/// Your layer lifts as it is, with a shadow that grows under it.
fn lift_own<'a>(ctx: &mut Ctx, detail: &Detail<'a>) -> Result<Lifted<'a>, BlocksError> {
    let source = detail.source;
    let state = ctx.state_at(source.string("id"), ctx.start)?;
    let from = Pose {
        x: state.x,
        y: state.y,
        scale_x: state.scale_x,
        scale_y: state.scale_y,
    };
    if !ctx.reduced {
        let up = soft_shadow(ctx, from.scale_x * detail.grow, 0.6);
        let shadow = motion(
            "Lift shadow",
            span(ctx.start, GROW),
            SETTLE,
            json!({ "shadow": shadow_of(source) }),
            json!({ "shadow": up }),
        );
        ctx.animate_layer(source, "detail", "shadow", shadow);
        let drop = motion(
            "Drop shadow",
            span(ctx.end - BACK, BACK),
            FLY,
            json!({ "shadow": up }),
            json!({ "shadow": shadow_of(source) }),
        );
        ctx.animate_layer(source, "detail", "drop", drop);
    }
    Ok(Lifted {
        targets: vec![(Target::Scene(source), "detail")],
        width: state.width,
        height: state.height,
        from,
    })
}

/// A copy of the part in a rounded, clipped card lifts, over a plate that carries the shadow.
fn lift_copy<'a>(ctx: &mut Ctx, detail: &Detail<'a>) -> Result<Lifted<'a>, BlocksError> {
    let (source, region, place) = (detail.source, detail.region, detail.place);
    let from = Pose {
        x: region.x,
        y: region.y,
        scale_x: 1.0,
        scale_y: 1.0,
    };
    let size = json!({ "width": region.width, "height": region.height });
    let at = object(from.json());
    let radius = whole(0.04 * region.width);
    let mut plate = object(
        json!({ "name": "Shadow", "radius": radius, "fill": "#000000",
        "opacity": 0.0, "shadow": soft_shadow(ctx, detail.grow, 0.6),
        "role": "decor", "allowOverlap": true }),
    );
    plate.extend(at.clone());
    plate.extend(object(size.clone()));
    let plate = ctx.add(
        "shadow",
        create_layer(LayerType::Rectangle, Value::Object(plate)),
    );
    let mut card = object(
        json!({ "name": "Detail", "clipContent": true, "radius": radius,
        "opacity": 0.0, "role": "decor", "allowOverlap": true }),
    );
    card.extend(at);
    card.extend(object(size));
    let card = ctx.add("card", create_layer(LayerType::Group, Value::Object(card)));
    // The copy keeps the source's look and media (a clip plays in step, silent).
    let mut look = source.clone();
    for key in ["id", "name", "parentId", "animations", "move", "recipe"] {
        look.remove(key);
    }
    look.extend(object(json!({
        "x": round_to(place.x - region.x, 1), "y": round_to(place.y - region.y, 1),
        "width": place.width, "height": place.height, "scaleX": 1.0, "scaleY": 1.0,
        "rotation": 0.0, "opacity": 1.0, "role": "decor", "allowOverlap": true,
    })));
    if source.string("type") == "video" {
        look.put("volume", 0.0);
    }
    let copy = create_layer(type_of(source)?, Value::Object(look));
    ctx.add_at("copy", copy, Place::Top, Some(card));
    // It shows over the original the moment it starts to lift, and goes when it is back.
    for layer in [plate, card] {
        if !ctx.reduced {
            let show = entering(
                "Show",
                span(ctx.start, 0.05),
                FADE,
                json!({ "opacity": 0.0 }),
                json!({ "opacity": 1.0 }),
            );
            ctx.animate(layer, "show", show);
        }
        ctx.animate(layer, "hide", hide(ctx.end));
    }
    // Its shadow fades as it goes back, so it lands flush with the original.
    if !ctx.reduced {
        let off = motion(
            "Shadow off",
            span(ctx.end - BACK, BACK),
            FADE,
            json!({ "opacity": 1.0 }),
            json!({ "opacity": 0.0 }),
        );
        ctx.animate(plate, "drop", off);
    }
    Ok(Lifted {
        targets: vec![(Target::Made(plate), ""), (Target::Made(card), "")],
        width: region.width,
        height: region.height,
        from,
    })
}

/// Each target lifts, pushes in slowly and goes back; under reduced motion it fades in already up.
fn lift_up(ctx: &mut Ctx, lifted: &Lifted, grow: f64) {
    let exit_at = ctx.end - BACK;
    let up = centered(
        lifted.width,
        lifted.height,
        frame_center(ctx),
        lifted.from.scale_x * grow,
    );
    let pushed = (
        round_to(up.scale_x * 1.03, 4),
        round_to(up.scale_y * 1.03, 4),
    );
    let (start, reduced) = (ctx.start, ctx.reduced);
    for (target, role) in &lifted.targets {
        let mut animate =
            |name: &str, animation: Object| animate_on(ctx, *target, role, name, animation);
        if reduced {
            // Calm: the copy fades in already up and fades out again.
            animate(
                "up",
                motion("Up", span(start, 0.05), FADE, up.json(), up.json()),
            );
            animate(
                "fade",
                motion(
                    "Fade in",
                    span(start, 0.4),
                    FADE,
                    json!({ "opacity": 0.0 }),
                    json!({ "opacity": 1.0 }),
                ),
            );
            animate(
                "out",
                motion(
                    "Fade out",
                    span(exit_at, BACK),
                    FADE,
                    json!({ "opacity": 1.0 }),
                    json!({ "opacity": 0.0 }),
                ),
            );
            continue;
        }
        animate(
            "lift",
            motion(
                "Lift",
                span(start, GROW),
                SETTLE,
                lifted.from.json(),
                up.json(),
            ),
        );
        animate(
            "push",
            motion(
                "Slow push",
                span(start + GROW, exit_at - start - GROW),
                DRIFT,
                json!({ "scaleX": up.scale_x, "scaleY": up.scale_y }),
                json!({ "scaleX": pushed.0, "scaleY": pushed.1 }),
            ),
        );
        let held = Pose {
            scale_x: pushed.0,
            scale_y: pushed.1,
            ..up
        };
        animate(
            "back",
            motion(
                "Back",
                span(exit_at, BACK),
                FLY,
                held.json(),
                lifted.from.json(),
            ),
        );
    }
}

fn lift_focus(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let detail = detail_of(ctx, input)?;
    dim_behind(ctx, &detail)?;
    let reduced_tags = || Some(vec!["depth-blur".to_string()]);
    let lifted = if detail.own {
        if ctx.reduced {
            ctx.note("reduced motion: the detail stays in place while the rest dims");
            return Ok(Finish {
                tags: reduced_tags(),
                ..Finish::at(ctx.end)
            });
        }
        lift_own(ctx, &detail)?
    } else {
        lift_copy(ctx, &detail)?
    };
    lift_up(ctx, &lifted, detail.grow);
    Ok(Finish {
        tags: ctx.reduced.then(reduced_tags).flatten(),
        ..Finish::at(ctx.end)
    })
}

// ---- card-into-device ---------------------------------------------------------------------
// A big card, leaning a few degrees, turns flat over 0.5 s and gains a thin light frame; then it
// shrinks about 3x in 0.6 s (expo-out) onto its slot in a phone's screen while the phone fades in
// around it. Speed streaks are off unless asked.

const TURN_AT: f64 = 0.4;
const TURN: f64 = 0.5;
const LAND_AT: f64 = 1.1;
const LAND: f64 = 0.6;
const DENSITY: f64 = 160.0;

pub const CARD_INTO_DEVICE: Behavior = Behavior::new(card_into_device);

/// The card that goes into the phone: where it is animated, its role there, and how big it is.
struct Card<'a> {
    target: Target<'a>,
    role: &'static str,
    layer: Object,
    /// The scale at which it fills its slot.
    land: f64,
}

/// The phone's slot on screen, from the device's box and the part rect in percent of the layer.
fn slot_of(ctx: &mut Ctx, device: &Object, input: &Object) -> Result<RectBox, BlocksError> {
    let spec = input.get("into").cloned().map(object).unwrap_or_default();
    let inside = ctx.inside(spec.text("layer").unwrap_or_default(), "into")?;
    let at = ctx.box_at(device.string("id"), ctx.start)?;
    let scale = at.width / device.number("width");
    let [rx, ry, rw, rh] = spec.rect("rect").unwrap_or([0.0, 0.0, 100.0, 100.0]);
    let inner = inside.area;
    Ok(RectBox::new(
        at.x + (inner.x + inner.width * rx / 100.0) * scale,
        at.y + (inner.y + inner.height * ry / 100.0) * scale,
        inner.width * rw * scale / 100.0,
        inner.height * rh * scale / 100.0,
    ))
}

/// Your card layer, or a card made from the picture in the slot's shape (the picture fills it).
fn card_for<'a>(
    ctx: &mut Ctx<'a>,
    input: &Object,
    device: &Object,
    slot: RectBox,
) -> Result<Card<'a>, BlocksError> {
    if let Some(name) = input.text("card").filter(|name| !name.is_empty()) {
        let card = ctx.layer(name, "card")?;
        let id = card.string("id");
        if id == device.string("id") {
            return refuse("card-into-device: card and into must be two layers.".into());
        }
        if ctx.order(id) < ctx.order(device.string("id")) {
            ctx.raise(id, device.string("id"));
        }
        let land = (slot.width / card.number("width")).min(slot.height / card.number("height"));
        return Ok(Card {
            target: Target::Scene(card),
            role: "card",
            layer: card.clone(),
            land,
        });
    }
    let picture = ctx.picture(input.text("picture").unwrap_or_default())?;
    let video = picture.duration > 0.0;
    let mut fields = object(json!({
        "name": "Card", "src": picture.src,
        "x": round_to(slot.x, 1), "y": round_to(slot.y, 1),
        "width": round_to(slot.width, 1), "height": round_to(slot.height, 1),
        "radius": whole(slot.width.min(slot.height) * 0.06),
        "stroke": "#FFFFFF", "strokeWidth": 0.0, "role": "decor", "allowOverlap": true,
    }));
    if video {
        fields.put("mediaSourceDuration", picture.duration);
        fields.put("volume", 0.0);
    }
    let kind = if video {
        LayerType::Video
    } else {
        LayerType::Image
    };
    let part = ctx.add("card", create_layer(kind, Value::Object(fields)));
    Ok(Card {
        target: Target::Made(part),
        role: "",
        layer: ctx.made(part).clone(),
        land: 1.0,
    })
}

/// Under reduced motion the card fades in already on its slot, and the phone fades in with it.
fn fade_into_slot(
    ctx: &mut Ctx,
    card: &Card,
    device: &Object,
    landed: Pose,
    appear: bool,
) -> Result<Finish, BlocksError> {
    let t0 = ctx.start;
    let fade = entering(
        "Fade in",
        span(t0, 0.5),
        FADE,
        landed.with(json!({ "opacity": 0.0 })),
        landed.with(json!({ "opacity": 1.0 })),
    );
    animate_on(ctx, card.target, card.role, "in", fade);
    if appear {
        let opacity = ctx.state_at(device.string("id"), ctx.start)?.opacity;
        let fade = entering(
            "Fade in",
            span(t0, 0.5),
            FADE,
            json!({ "opacity": 0.0 }),
            json!({ "opacity": opacity }),
        );
        ctx.animate_layer(device, "device", "in", fade);
    }
    Ok(Finish {
        tags: Some(vec!["device-in-scene".into()]),
        ..Finish::at(round(ctx.end.max(t0 + 0.6)))
    })
}

fn card_into_device(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let spec = input.get("into").cloned().map(object).unwrap_or_default();
    let inside = ctx.inside(spec.text("layer").unwrap_or_default(), "into")?;
    let device = ctx.layer(inside.top, "into")?;
    let slot = slot_of(ctx, device, input)?;
    let slot_center = center_of(slot);
    let card = card_for(ctx, input, device, slot)?;
    let (width, height) = (card.layer.number("width"), card.layer.number("height"));
    let middle = frame_center(ctx);
    let wide = if ctx.frame.portrait() { 0.85 } else { 0.6 };
    let big = (ctx.frame.width * wide / width).min(ctx.frame.height * 0.62 / height);
    let landed = centered(width, height, slot_center, card.land);
    let appear = input.text("device").unwrap_or("appear") == "appear";
    if ctx.reduced {
        return fade_into_slot(ctx, &card, device, landed, appear);
    }
    let device_state = ctx.state_at(device.string("id"), ctx.start)?;
    let drifted = card_arrives(ctx, &card, input, (width, height), middle, big);
    let line = round_to(2.0 * ctx.style.scale / big, 2);
    let land_at = ctx.start + LAND_AT;
    let into = motion(
        "Into the slot",
        span(land_at, LAND),
        SETTLE,
        drifted.json(),
        landed.json(),
    );
    animate_on(ctx, card.target, card.role, "land", into);
    let stroke = card
        .layer
        .get("stroke")
        .cloned()
        .unwrap_or_else(|| json!("#FFFFFF"));
    let unframe = motion(
        "Frame off",
        span(land_at, 0.3),
        FADE,
        json!({ "strokeWidth": line }),
        json!({ "stroke": stroke, "strokeWidth": card.layer.number("strokeWidth") }),
    );
    animate_on(ctx, card.target, card.role, "unframe", unframe);
    if appear {
        let near = centered(
            device_state.width,
            device_state.height,
            point(
                device_state.x + device_state.width / 2.0,
                device_state.y + device_state.height / 2.0,
            ),
            device_state.scale_x * 1.08,
        );
        let at = Pose {
            x: device_state.x,
            y: device_state.y,
            scale_x: device_state.scale_x,
            scale_y: device_state.scale_y,
        };
        let appears = entering(
            "Appear",
            span(land_at + 0.05, LAND),
            SETTLE,
            near.with(json!({ "opacity": 0.0 })),
            at.with(json!({ "opacity": device_state.opacity })),
        );
        ctx.animate_layer(device, "device", "in", appears);
    }
    let mut end = ctx.end.max(land_at + LAND);
    let streaks = input.amount("streaks").unwrap_or(0.0);
    if streaks > 0.0 {
        end = end.max(add_streaks(
            ctx,
            device,
            slot_center,
            land_at + 0.2,
            streaks,
        ));
    }
    let tags = (streaks > 0.0).then(|| vec!["device-in-scene".to_string(), "speed-lines".into()]);
    Ok(Finish {
        tags,
        ..Finish::at(round(end))
    })
}

/// The card arrives big in the middle, turned away, drifts a little closer, turns flat and gains a
/// thin light frame. Returns the pose it drifted to, where it shrinks from.
fn card_arrives(
    ctx: &mut Ctx,
    card: &Card,
    input: &Object,
    size: (f64, f64),
    middle: Point,
    big: f64,
) -> Pose {
    let t0 = ctx.start;
    let (target, role) = (card.target, card.role);
    let shown = centered(size.0, size.1, middle, big);
    let drifted = centered(size.0, size.1, middle, big * 1.02);
    let arrive = entering(
        "Arrive",
        span(t0, 0.35),
        SETTLE,
        centered(size.0, size.1, middle, big * 0.94).with(json!({ "opacity": 0.0 })),
        shown.with(json!({ "opacity": 1.0 })),
    );
    animate_on(ctx, target, role, "in", arrive);
    let drift = motion(
        "Drift",
        span(t0 + 0.35, LAND_AT - 0.35),
        DRIFT,
        shown.json(),
        drifted.json(),
    );
    animate_on(ctx, target, role, "drift", drift);
    // The turn is a lean in the picture's plane: a 3D flip draws seams across a picture and a
    // bulge makes its edges jagged.
    let tilt = input.amount("tilt").unwrap_or(5.0);
    if tilt > 0.0 {
        let rest = card.layer.number("rotation");
        let turned = json!({ "rotation": round_to(rest - tilt, 2) });
        let leaning = json!({ "rotation": round_to(rest - tilt * 0.85, 2) });
        let away = entering(
            "Turned away",
            span(t0, TURN_AT),
            DRIFT,
            turned,
            leaning.clone(),
        );
        animate_on(ctx, target, role, "tilt", away);
        let flat = motion(
            "Turn flat",
            span(t0 + TURN_AT, TURN),
            WHIP,
            leaning,
            json!({ "rotation": rest }),
        );
        animate_on(ctx, target, role, "turn", flat);
    }
    let line = round_to(2.0 * ctx.style.scale / big, 2);
    let frame = motion(
        "Frame",
        span(t0 + TURN_AT + 0.1, 0.4),
        FADE,
        json!({ "stroke": "#FFFFFF", "strokeWidth": 0.0 }),
        json!({ "stroke": "#FFFFFF", "strokeWidth": line }),
    );
    animate_on(ctx, target, role, "frame", frame);
    drifted
}

/// Speed streaks burst from the slot as the card lands and die away over 1.5 s; returns when they
/// are gone.
fn add_streaks(
    ctx: &mut Ctx,
    device: &Object,
    slot_center: Point,
    burst_at: f64,
    streaks: f64,
) -> f64 {
    let lines = create_layer(
        LayerType::Rectangle,
        json!({ "name": "Streaks", "x": 0.0, "y": 0.0, "width": ctx.frame.width,
            "height": ctx.frame.height, "fillEnabled": false, "strokeWidth": 0.0,
            "blendMode": "add", "role": "decor", "allowOverlap": true }),
    );
    let lines = ctx.add_at("streaks", lines, Place::below(device), None);
    let scale = ctx.style.scale;
    let seed = ctx.rng.pick(&[3, 7, 11, 19]);
    let sparks = effect(
        "Streaks",
        "sparks",
        span(burst_at, 1.5),
        FADE,
        Value::Null,
        json!({
            "count": whole(DENSITY * streaks), "size": round_to((2.2 * scale).max(1.5), 1),
            "speed": whole(3000.0 * scale), "direction": 0.0, "spread": 360.0, "gravity": 0.0,
            "wind": 0.0, "turbulence": 0.0, "lifetime": 0.7, "color": "#FFFFFF",
            "color2": ctx.style.paint("accent"), "opacity": 0.9, "softness": 0.5, "glow": 0.1,
            "flicker": 0.0, "trail": 0.5, "emitter": "point",
            "originX": round(slot_center.x / ctx.frame.width),
            "originY": round(slot_center.y / ctx.frame.height),
            "prewarm": false, "seed": seed, "loop": 0.0,
        }),
    );
    ctx.animate(lines, "streaks", with(sparks, "keepStill", "off"));
    let die = motion(
        "Die away",
        span(burst_at, 1.5),
        LEAVE,
        json!({ "opacity": 1.0 }),
        json!({ "opacity": 0.0 }),
    );
    ctx.animate(lines, "fade", die);
    ctx.animate(lines, "hide", hide(burst_at + 1.5));
    burst_at + 1.5
}
