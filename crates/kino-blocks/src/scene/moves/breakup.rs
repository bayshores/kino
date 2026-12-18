//! Moves that break the old shot apart on the way to the next: smear (the old shot's colors are
//! dragged into streaks while the next shot's lines show through, a datamosh look) and shatter (the
//! old shot breaks into shards of glass that carry its picture and fly apart). Both are built from
//! copies of the shots, a group's frame rate (on twos), blend modes and path masks.
use super::fields::Input;
use super::kit::{Curve, effect, entering, hide, motion, show, span};
use super::runner::{Behavior, Ctx, Finish, Part, Place};
use super::transitions::{cross_fade, start_clips};
use crate::BlocksError;
use crate::scene::build::Seeded;
use crate::scene::values::{Fields, Object, create_layer, object, round, round_to, whole};
use kino_schema::LayerType;
use serde_json::{Value, json};
use std::f64::consts::PI;

const MASK: &str = "#FFFFFF";
const EDGE: &str = "#FFFFFF";
const FADE: Curve = Curve::Bezier([0.33, 0.0, 0.67, 1.0]);
/// The drag builds slowly, then pours: the streaks are longest just before the landing.
const DRAG: Curve = Curve::Bezier([0.5, 0.0, 0.9, 0.7]);
/// Shards burst out fast and keep going.
const BURST: Curve = Curve::Bezier([0.2, 0.6, 0.5, 1.0]);
const SETTLE: Curve = Curve::Bezier([0.16, 1.0, 0.3, 1.0]);

/// One frame at the 30 fps the move's flicks are counted in.
const FRAME: f64 = 1.0 / 30.0;
/// The smear's own frame rate: held on twos at about 30 fps.
const SMEAR_FPS: f64 = 15.0;

// ---- what the moves share ------------------------------------------------------------------

/// A number field of a layer, or `fallback` when it has none.
fn field(layer: &Object, key: &str, fallback: f64) -> f64 {
    layer.get(key).and_then(Value::as_f64).unwrap_or(fallback)
}

/// The second of the file a clip shows at scene time `time`.
fn file_second(layer: &Object, time: f64) -> f64 {
    let moved = (time - field(layer, "mediaStart", 0.0)) * field(layer, "mediaSpeed", 1.0);
    (field(layer, "mediaOffset", 0.0) + moved).max(0.0)
}

/// A copy of a picture or clip as a part of the move, drawn where `layer` is at the move's start
/// (moved back by `offset`), playing in step with the clip from the move's start on. Near the
/// file's end it holds the last frame.
fn copy_of(
    ctx: &mut Ctx,
    part: &str,
    layer: &Object,
    place: Place,
    parent: Option<Part>,
    (offset_x, offset_y): (f64, f64),
    extra: Value,
) -> Result<Part, BlocksError> {
    let id = layer.string("id");
    let kind = layer.string("type");
    let copied = match kind {
        "video" => LayerType::Video,
        "image" => LayerType::Image,
        _ => {
            return super::runner::refuse(format!(
                "{}: {id} is a {kind}; give a picture or a clip (a group cannot be copied).",
                ctx.name()
            ));
        }
    };
    let state = ctx.state_at(id, ctx.start)?;
    let mut copy = layer.clone();
    for key in ["id", "name", "animations", "move", "parentId", "isMask"] {
        copy.remove(key);
    }
    copy.extend(object(json!({
        "x": round_to(state.x - offset_x, 1), "y": round_to(state.y - offset_y, 1),
        "width": state.width, "height": state.height,
        "scaleX": state.scale_x, "scaleY": state.scale_y, "rotation": state.rotation,
        "opacity": 1.0, "role": "decor", "allowOverlap": true,
    })));
    if copied == LayerType::Video {
        let second = round(file_second(layer, ctx.start));
        let source = field(layer, "mediaSourceDuration", 0.0);
        let room = if source > 0.0 {
            (source - second) / field(layer, "mediaSpeed", 1.0)
        } else {
            f64::INFINITY
        };
        copy.extend(object(json!({
            "mediaStart": ctx.start, "mediaOffset": second, "volume": 0.0,
            "mediaDuration": round((ctx.duration + 0.1).min(room).max(0.04)),
            "mediaFreeze": "last",
        })));
    }
    copy.extend(object(extra));
    Ok(ctx.add_at(
        part,
        create_layer(copied, Value::Object(copy)),
        place,
        parent,
    ))
}

/// The parts go just above whichever shot is higher, so they cover both.
fn above_both(ctx: &Ctx, from: &Object, to: &Object) -> Place {
    if ctx.order(to.string("id")) > ctx.order(from.string("id")) {
        Place::above(to)
    } else {
        Place::above(from)
    }
}

fn pair<'a>(ctx: &mut Ctx<'a>) -> Result<(&'a Object, &'a Object), BlocksError> {
    let from = ctx.named("from")?;
    let to = ctx.named("to")?;
    if from.string("id") == to.string("id") {
        return ctx.refuse("needs two different layers.");
    }
    Ok((from, to))
}

/// A color-grade, invert or rgb-shift effect that stays the same all move long.
fn steady(name: &str, key: &str, span: super::kit::Span, curve: Curve, look: Value) -> Object {
    effect(name, key, span, curve, look.clone(), look)
}

// ---- smear ---------------------------------------------------------------------------------

pub const SMEAR: Behavior = Behavior::new(smear);

fn smear(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let (from, to) = pair(ctx)?;
    if ctx.reduced {
        cross_fade(ctx, Some(from), to);
        return Ok(Finish::default());
    }
    let amount = input.amount("amount").unwrap_or(1.0);
    let angle = input.amount("angle").unwrap_or(-25.0);
    let flicker = input.amount("flicker").unwrap_or(2.0);
    let fps = input.amount("fps").unwrap_or(SMEAR_FPS);
    let (start, duration) = (ctx.start, ctx.duration);
    // The landing: the smear keeps 2 frames per flick (smear, then the next shot) at the end.
    let land = round((start + duration * 0.4).max(ctx.end - flicker * 4.0 * FRAME));
    let frame = ctx.frame;
    let place = above_both(ctx, from, to);
    let group = ctx.add_at(
        "smear",
        create_layer(
            LayerType::Group,
            json!({ "x": 0.0, "y": 0.0, "width": frame.width, "height": frame.height,
                "frameRate": fps, "role": "decor", "allowOverlap": true }),
        ),
        place,
        None,
    );
    let drag = copy_of(
        ctx,
        "drag",
        from,
        Place::Top,
        Some(group),
        (0.0, 0.0),
        json!({}),
    )?;
    // The next shot as lines only: two copies a hair apart, the upper one in difference blend, are
    // black where the picture is flat and light only along its contours; the group inverts that
    // and multiplies it over the drag, so flat or dark areas leave the drag's colors alone.
    let scale = frame.scale();
    let lines = ctx.add_at(
        "lines",
        create_layer(
            LayerType::Group,
            json!({ "x": 0.0, "y": 0.0, "width": frame.width, "height": frame.height,
                "blendMode": "multiply", "role": "decor", "allowOverlap": true }),
        ),
        Place::Above(ctx.id_of(drag)),
        Some(group),
    );
    let sharp = copy_of(
        ctx,
        "lines-a",
        to,
        Place::Top,
        Some(lines),
        (0.0, 0.0),
        json!({}),
    )?;
    // 2 px at 1080 tall finds the drawn contours and skips compression noise.
    let step = round(2.0 * scale).max(1.0);
    let above_sharp = Place::Above(ctx.id_of(sharp));
    copy_of(
        ctx,
        "lines-b",
        to,
        above_sharp,
        Some(lines),
        (-step, -step),
        json!({ "blendMode": "difference" }),
    )?;
    start_clips(ctx, to.string("id"), start);
    drag_the_colors(ctx, drag, (amount, angle), scale);
    let ink = json!({ "brightness": 3.0, "contrast": 1.0, "saturation": 0.0 });
    let whole_move = span(start, duration);
    ctx.animate(
        lines,
        "ink",
        steady("Lines only", "color-grade", whole_move, FADE, ink),
    );
    let invert = steady(
        "Edges to lines",
        "invert",
        whole_move,
        FADE,
        json!({ "amount": 1.0 }),
    );
    ctx.animate(lines, "invert", invert);
    // A slight color split along the drag.
    let split = json!({ "amount": 0.08, "direction": angle });
    ctx.animate(
        lines,
        "split",
        steady("Line split", "rgb-shift", whole_move, FADE, split),
    );
    let comes_in = entering(
        "Lines in",
        span(start, 0.04_f64.max((land - start) * 0.35)),
        FADE,
        json!({ "opacity": 0.0 }),
        json!({ "opacity": 1.0 }),
    );
    ctx.animate(lines, "in", comes_in);
    // The old shot is gone under the smear at once; the next shot is under it all along.
    ctx.animate_layer(from, "from", "hide", hide(start + 0.001));
    if start > 0.0 {
        ctx.animate(group, "show", show(start));
    }
    ctx.animate(group, "hide", hide(land));
    for flick in 0..flicker as usize {
        let back = land + (flick as f64 * 4.0 + 2.0) * FRAME;
        ctx.animate(group, &format!("show-{}", flick + 1), show(back));
        ctx.animate(
            group,
            &format!("hide-{}", flick + 1),
            hide(back + 2.0 * FRAME),
        );
    }
    ctx.note(format!(
        "smear {} -> {}: drag {}-{land} s at {angle} degrees, amount {amount}, on {fps} fps; {flicker} flicks back, clean from {} s",
        from.string("id"),
        to.string("id"),
        round(start),
        round(land + flicker * 4.0 * FRAME),
    ));
    Ok(Finish::default())
}

/// The old shot's colors pour along the angle: mirrored edges so nothing transparent is dragged
/// in, a warp, a directional blur, loud pastel colors and a little travel along the angle.
fn drag_the_colors(ctx: &mut Ctx, drag: Part, (amount, angle): (f64, f64), scale: f64) {
    let (start, duration) = (ctx.start, ctx.duration);
    let whole_move = span(start, duration);
    let edges = json!({ "mode": "mirror", "extend": 0.3 });
    ctx.animate(
        drag,
        "edges",
        effect(
            "Mirror edges",
            "edge-fill",
            whole_move,
            FADE,
            edges.clone(),
            edges,
        ),
    );
    let warp = |by: f64| json!({ "amount": by, "noiseScale": 1.5, "speed": 3.0, "seed": 9.0 });
    ctx.animate(
        drag,
        "warp",
        effect(
            "Warp",
            "fluid-warp",
            whole_move,
            DRAG,
            warp(0.0),
            warp(round(120.0 * amount * scale).min(128.0)),
        ),
    );
    let blur = |length: f64| json!({ "length": round(length * amount * scale), "angle": angle });
    ctx.animate(
        drag,
        "drag",
        effect(
            "Drag",
            "directional-blur",
            whole_move,
            DRAG,
            blur(60.0),
            blur(320.0),
        ),
    );
    let loud = json!({ "brightness": 2.2, "contrast": 1.2, "saturation": 2.0 });
    ctx.animate(
        drag,
        "grade",
        steady("Streak color", "color-grade", whole_move, FADE, loud),
    );
    // The drag travels a little along its angle: 6% of the frame width per unit of amount.
    let turn = angle * PI / 180.0;
    let travel = ctx.frame.width * 0.06 * amount;
    let (x, y) = (ctx.made(drag).number("x"), ctx.made(drag).number("y"));
    let moves = motion(
        "Travel",
        whole_move,
        DRAG,
        json!({ "x": x, "y": y }),
        json!({ "x": round_to(x + turn.cos() * travel, 1), "y": round_to(y + turn.sin() * travel, 1) }),
    );
    ctx.animate(drag, "travel", moves);
}

// ---- shatter -------------------------------------------------------------------------------

pub const SHATTER: Behavior = Behavior::new(shatter);

type Point = [f64; 2];

/// The cell of `seeds[index]` inside the frame rectangle (a Voronoi cell by half-plane clipping).
fn shard_cell(seeds: &[Point], index: usize, width: f64, height: f64) -> Vec<Point> {
    let mut polygon = vec![[0.0, 0.0], [width, 0.0], [width, height], [0.0, height]];
    let [px, py] = seeds[index];
    for (other, [qx, qy]) in seeds.iter().copied().enumerate() {
        if other == index || polygon.len() < 3 {
            continue;
        }
        // Keep the side nearer p: points where (x - mid) . (q - p) <= 0.
        let (nx, ny) = (qx - px, qy - py);
        let (mx, my) = ((px + qx) / 2.0, (py + qy) / 2.0);
        let side = |[x, y]: Point| (x - mx) * nx + (y - my) * ny;
        let mut kept = Vec::new();
        for (at, point) in polygon.iter().enumerate() {
            let next = polygon[(at + 1) % polygon.len()];
            let (a, b) = (side(*point), side(next));
            if a <= 0.0 {
                kept.push(*point);
            }
            if (a < 0.0 && b > 0.0) || (a > 0.0 && b < 0.0) {
                let share = a / (a - b);
                kept.push([
                    point[0] + (next[0] - point[0]) * share,
                    point[1] + (next[1] - point[1]) * share,
                ]);
            }
        }
        polygon = kept;
    }
    polygon
}

/// A shard's box: whole pixels around its corners, at least one pixel each way.
#[derive(Clone, Copy)]
struct Box2 {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl Box2 {
    fn around(polygon: &[Point]) -> Self {
        let low = |axis: usize| {
            polygon
                .iter()
                .map(|point| point[axis])
                .fold(f64::INFINITY, f64::min)
        };
        let high = |axis: usize| {
            polygon
                .iter()
                .map(|point| point[axis])
                .fold(f64::NEG_INFINITY, f64::max)
        };
        let (x, y) = (low(0).floor(), low(1).floor());
        Self {
            x,
            y,
            width: (high(0).ceil() - x).max(1.0),
            height: (high(1).ceil() - y).max(1.0),
        }
    }

    fn rect(self) -> Value {
        json!({ "x": self.x, "y": self.y, "width": self.width, "height": self.height })
    }
}

/// The sides of a shard that are cracks (not on the frame's border), as an open path in its box;
/// empty when none.
fn crack_path(polygon: &[Point], area: Box2, width: f64, height: f64) -> String {
    let on_border = |[ax, ay]: Point, [bx, by]: Point| {
        (ax.abs() < 0.5 && bx.abs() < 0.5)
            || ((ax - width).abs() < 0.5 && (bx - width).abs() < 0.5)
            || (ay.abs() < 0.5 && by.abs() < 0.5)
            || ((ay - height).abs() < 0.5 && (by - height).abs() < 0.5)
    };
    let corner = |[x, y]: Point| format!("{} {}", round_to(x - area.x, 1), round_to(y - area.y, 1));
    let mut path = String::new();
    let mut open = false;
    for (at, start) in polygon.iter().enumerate() {
        let end = polygon[(at + 1) % polygon.len()];
        if on_border(*start, end) {
            open = false;
            continue;
        }
        if !open {
            if !path.is_empty() {
                path.push(' ');
            }
            path.push_str(&format!("M{}", corner(*start)));
        }
        path.push_str(&format!(" L{}", corner(end)));
        open = true;
    }
    path
}

/// The closed outline of a shard in its own box.
fn outline_path(polygon: &[Point], area: Box2) -> String {
    let steps: Vec<String> = polygon
        .iter()
        .enumerate()
        .map(|(at, [x, y])| {
            let letter = if at == 0 { "M" } else { "L" };
            format!(
                "{letter}{} {}",
                round_to(x - area.x, 1),
                round_to(y - area.y, 1)
            )
        })
        .collect();
    format!("{} Z", steps.join(" "))
}

/// The dice: the move's own seeded draws when the edit gave a seed, else the scene's.
struct Dice {
    own: Option<Seeded>,
}

impl Dice {
    fn roll(&mut self, ctx: &mut Ctx) -> f64 {
        match &mut self.own {
            Some(own) => own.roll(),
            None => ctx.rng.roll(),
        }
    }
}

/// Seeded pieces: half gather near the break point (small shards), the rest anywhere (big ones).
fn shard_seeds(ctx: &mut Ctx, dice: &mut Dice, count: usize, (cx, cy): (f64, f64)) -> Vec<Point> {
    let (width, height) = (ctx.frame.width, ctx.frame.height);
    let near = count.div_ceil(2);
    let mut seeds = Vec::new();
    for index in 0..count {
        if index < near {
            let turn = dice.roll(ctx) * PI * 2.0;
            let reach = dice.roll(ctx).sqrt() * width.min(height) * 0.35;
            seeds.push([
                (cx + turn.cos() * reach).max(1.0).min(width - 1.0),
                (cy + turn.sin() * reach).max(1.0).min(height - 1.0),
            ]);
        } else {
            let x = 1.0 + dice.roll(ctx) * (width - 2.0);
            let y = 1.0 + dice.roll(ctx) * (height - 2.0);
            seeds.push([x, y]);
        }
    }
    seeds
}

/// What one shatter shares between its shards.
struct Break {
    /// Where it breaks, in pixels.
    at: (f64, f64),
    spread: f64,
    fringe: f64,
    edge: f64,
    /// When the shards fly: after the short crack.
    fly_start: f64,
    fly_duration: f64,
}

fn shatter(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let (from, to) = pair(ctx)?;
    if ctx.reduced {
        cross_fade(ctx, Some(from), to);
        return Ok(Finish::default());
    }
    let frame = ctx.frame;
    let count = input.amount("shards").unwrap_or(12.0) as usize;
    let [point_x, point_y] = input.pair("point").unwrap_or([50.0, 45.0]);
    let at = (
        point_x / 100.0 * frame.width,
        point_y / 100.0 * frame.height,
    );
    let mut dice = Dice {
        own: input.amount("seed").map(|seed| Seeded::new(seed + 1.0)),
    };
    let seeds = shard_seeds(ctx, &mut dice, count, at);
    // A short crack first (light edges, no motion), then the burst.
    let crack = (ctx.duration * 0.15).min(0.1);
    let burst = Break {
        at,
        spread: input.amount("spread").unwrap_or(0.6),
        fringe: input.amount("fringe").unwrap_or(0.12),
        edge: round_to(input.amount("edge").unwrap_or(2.0) * frame.scale(), 1),
        fly_start: ctx.start + crack,
        fly_duration: ctx.duration - crack,
    };
    let mut place = above_both(ctx, from, to);
    let mut made = 0;
    for index in 0..seeds.len() {
        let polygon = shard_cell(&seeds, index, frame.width, frame.height);
        if polygon.len() < 3 {
            continue;
        }
        made += 1;
        let shard = one_shard(ctx, &mut dice, from, &polygon, made, place, &burst)?;
        place = Place::Above(ctx.id_of(shard));
    }
    start_clips(ctx, to.string("id"), ctx.start);
    ctx.animate_layer(from, "from", "hide", hide(ctx.start + 0.001));
    // The next shot sits a little close and eases back as the glass clears.
    let (scale_x, scale_y) = (field(to, "scaleX", 1.0), field(to, "scaleY", 1.0));
    let settles = motion(
        "Settle",
        span(ctx.start, ctx.duration),
        SETTLE,
        json!({ "scaleX": 1.06 * scale_x, "scaleY": 1.06 * scale_y }),
        json!({ "scaleX": scale_x, "scaleY": scale_y }),
    );
    ctx.animate_layer(to, "to", "settle", settles);
    ctx.note(format!(
        "shatter {} -> {}: {made} shards from [{}, {}]%, cracks {}-{} s, gone at {} s",
        from.string("id"),
        to.string("id"),
        round(at.0 / frame.width * 100.0),
        round(at.1 / frame.height * 100.0),
        round(ctx.start),
        round(ctx.start + crack),
        ctx.end,
    ));
    Ok(Finish::default())
}

/// One shard: a mask group holding its outline, a copy of the old shot and its crack lines, that
/// flies away from the break point.
fn one_shard(
    ctx: &mut Ctx,
    dice: &mut Dice,
    from: &Object,
    polygon: &[Point],
    number: usize,
    place: Place,
    burst: &Break,
) -> Result<Part, BlocksError> {
    let frame = ctx.frame;
    let area = Box2::around(polygon);
    let mut group = object(area.rect());
    group.extend(object(
        json!({ "isMaskGroup": true, "role": "decor", "allowOverlap": true }),
    ));
    let shard = ctx.add_at(
        &format!("shard-{number}"),
        create_layer(LayerType::Group, Value::Object(group)),
        place,
        None,
    );
    let inside = |path: String, extra: Value| {
        let mut layer = object(json!({
            "x": 0.0, "y": 0.0, "width": area.width, "height": area.height, "path": path,
            "role": "decor", "allowOverlap": true,
        }));
        layer.extend(object(extra));
        create_layer(LayerType::Path, Value::Object(layer))
    };
    let mask = ctx.add_at(
        &format!("mask-{number}"),
        inside(
            outline_path(polygon, area),
            json!({ "fill": MASK, "isMask": true }),
        ),
        Place::Above(ctx.id_of(shard)),
        Some(shard),
    );
    let above_mask = Place::Above(ctx.id_of(mask));
    let picture = copy_of(
        ctx,
        &format!("piece-{number}"),
        from,
        above_mask,
        Some(shard),
        (area.x, area.y),
        json!({}),
    )?;
    // The light edge runs only along the cracks: a side on the frame's border is no crack.
    let lines = crack_path(polygon, area, frame.width, frame.height);
    if burst.edge > 0.0 && !lines.is_empty() {
        let stroke = ctx.color("color", EDGE);
        ctx.add_at(
            &format!("edge-{number}"),
            inside(
                lines,
                json!({ "fillEnabled": false, "stroke": stroke,
                    "strokeWidth": burst.edge * 2.0, "opacity": 0.7 }),
            ),
            Place::Above(ctx.id_of(picture)),
            Some(shard),
        );
    }
    fly_apart(ctx, dice, shard, area, burst);
    Ok(shard)
}

/// Away from the break point with a little turn, blurred along the flight, fringed, then faded.
fn fly_apart(ctx: &mut Ctx, dice: &mut Dice, shard: Part, area: Box2, burst: &Break) {
    let frame = ctx.frame;
    let (cx, cy) = burst.at;
    let (middle_x, middle_y) = (area.x + area.width / 2.0, area.y + area.height / 2.0);
    let mut away = (middle_x - cx).hypot(middle_y - cy);
    if away == 0.0 {
        away = 1.0;
    }
    let (ux, uy) = ((middle_x - cx) / away, (middle_y - cy) / away);
    let diagonal = frame.width.hypot(frame.height);
    let distance = diagonal * burst.spread * (0.7 + dice.roll(ctx) * 0.6);
    let turn = round_to((dice.roll(ctx) * 2.0 - 1.0) * 12.0, 1);
    let drop = frame.height * 0.08;
    let (start, duration) = (ctx.start, ctx.duration);
    let flight = span(burst.fly_start, burst.fly_duration);
    let flies = motion(
        "Fly apart",
        flight,
        BURST,
        json!({ "x": area.x, "y": area.y, "rotation": 0.0 }),
        json!({ "x": round_to(area.x + ux * distance, 1), "y": round_to(area.y + uy * distance + drop, 1),
            "rotation": turn }),
    );
    ctx.animate(shard, "fly", flies);
    // Motion blur along the flight, as long as a 180 degree shutter at 30 fps: the burst curve
    // starts at 3 times the mean speed, and the blur falls with the speed.
    let shutter =
        whole(3.0 * (ux * distance).hypot(uy * distance + drop) / burst.fly_duration / 60.0)
            .min(4000.0);
    let along = whole((uy * distance + drop).atan2(ux * distance) * 180.0 / PI);
    let blurs = effect(
        "Flight blur",
        "directional-blur",
        flight,
        BURST,
        json!({ "length": shutter, "angle": along }),
        json!({ "length": 0.0, "angle": along }),
    );
    ctx.animate(shard, "blur", blurs);
    let fades = motion(
        "Fade",
        span(start + duration * 0.6, duration * 0.4),
        FADE,
        json!({ "opacity": 1.0 }),
        json!({ "opacity": 0.0 }),
    );
    ctx.animate(shard, "fade", fades);
    if burst.fringe > 0.0 {
        let direction = round(uy.atan2(ux) * 180.0 / PI);
        let look = json!({ "amount": burst.fringe, "direction": direction });
        ctx.animate(
            shard,
            "fringe",
            steady("Fringe", "rgb-shift", span(start, duration), FADE, look),
        );
    }
    if start > 0.0 {
        ctx.animate(shard, "show", show(start));
    }
    ctx.animate(shard, "hide", hide(ctx.end));
}
