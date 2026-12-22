//! `pose`: names points on a drawn figure and moves them, with bones between them. The figure's
//! time is worked out here (`pose_rig`), and so is which part follows which bone (`pose_shape`).
//! The layer gets an ordinary program (`pose.wgsl`) with both in one list of numbers.

use kino_ops::{OperationContext, apply_operations};
use kino_render_gpu::RenderFrameOptions;
use kino_schema::{Animation, Document, EasingSpec, Layer, LayerType, MediaFreeze, Scene};
use kino_text::FontRegistry;
use serde_json::{Map, Value, json};

use crate::AgentService;
use crate::pose_rig::{Goal, Handle, P, Rig, Spot, Step, Turn, length, sub};
use crate::pose_shape::{Cells, Shape, weigh};
use crate::reach_ops::Reached;
use crate::stage_media::StageMedia;
use crate::track_op::{label, layer_index, round};

pub const HELP: &str = "pose {layer, pins:{head:[x,y], ...}, bones?:[[\"hip\",\"kneeL\"],[\"kneeL\",\"footL\"]], bend?:{kneeL:\"left\"|\"right\"|\"up\"|\"down\"}, start?, duration?:0.6, to?:{footL:[x,y]|{by:[dx,dy], turn:deg}|\"stay\"|\"rest\"}, easing?, loop?:true, poses?:[{...}], until?, moves?:[{start, duration, to, ...}], shutter?:0..1, remove?}: moves the parts of one drawn figure (a picture, a cut-out, a path, text or a group; freeze a clip first). pins name points in % of the layer's box. to moves pins over duration; pins it does not name stay, or follow their bone; send more moves in later pose ops, or several in moves: each starts where the last one ends unless it has a start. by is from where the pin is then; turn alone turns a joint with all that hangs on it; with a place it is the angle to keep (0 is level); \"stay\" holds a pin where it is, \"rest\" lets it go back. A bone goes from the pin nearer the body to the one farther out and keeps its length: moving footL bends kneeL. List the bones of the far side first: later ones lie in front. loop:true with poses is a cycle of duration seconds (a walk) until until. shutter blurs fast moves. A move with the start and a pin of an earlier one replaces it; remove:true takes everything off. For drawn, animated and puppet figures. Guide: library {topic:\"guide\", name:\"pose\"}.";

const CODE: &str = include_str!("pose.wgsl");
/// How the program begins, so kino knows its own.
pub(crate) const MARK: &str = "// kino pose:";
/// Where the layer keeps what was asked, so the next `pose` can add to it.
const KEPT: &str = "pose";
const NAME: &str = "Pose";

/// What an op may say; the first ones are not the agent's own.
const FIELDS: &[&str] = &[
    "type", "op", "sceneId", "scene", "layerId", "layer", "pins", "bones", "bend", "start",
    "duration", "to", "easing", "loop", "poses", "until", "moves", "shutter", "remove",
];
const MOVE_FIELDS: &[&str] = &[
    "start", "duration", "to", "easing", "loop", "poses", "until",
];
const MOST_PINS: usize = 48;
/// Rows of the list for the cells and for the keys (a list holds 4,096).
const CELL_ROWS: usize = 2_200;
const KEY_ROWS: usize = 1_700;
/// How many pixels of the figure are looked at, on its longer side.
const SEEN: f64 = 420.0;

fn number(from: &Value, key: &str) -> Result<Option<f64>, String> {
    match from.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => (v.as_f64().filter(|n| n.is_finite()))
            .map(Some)
            .ok_or_else(|| format!("pose {key} is a number.")),
    }
}

fn pair(value: &Value) -> Option<P> {
    let list = value.as_array().filter(|l| l.len() == 2)?;
    let [x, y] = [list[0].as_f64()?, list[1].as_f64()?];
    (x.is_finite() && y.is_finite()).then_some([x, y])
}

/// Adds what `op` says to what the layer kept; moves come out in order of their start.
fn add_to(kept: &mut Map<String, Value>, op: &Value, first: f64) -> Result<(), String> {
    for key in ["pins", "bend"] {
        if let Some(given) = op.get(key).filter(|v| !v.is_null()) {
            let given = given
                .as_object()
                .ok_or_else(|| format!("pose {key} is an object by pin name."))?;
            let all = kept.entry(key).or_insert_with(|| json!({}));
            let all = all
                .as_object_mut()
                .ok_or("pose: the kept pins are damaged.")?;
            for (name, value) in given {
                match value {
                    Value::Null => all.remove(name),
                    value => all.insert(name.clone(), value.clone()),
                };
            }
        }
    }
    for key in ["bones", "shutter"] {
        if let Some(given) = op.get(key) {
            kept.insert(key.into(), given.clone());
        }
    }
    let mut moves: Vec<Value> = match kept.remove("moves") {
        Some(Value::Array(list)) => list,
        _ => Vec::new(),
    };
    let own = op.get("to").is_some() || op.get("poses").is_some();
    let given: Vec<&Value> = match op.get("moves") {
        Some(Value::Array(list)) => list.iter().chain(own.then_some(op)).collect(),
        Some(v) if !v.is_null() => return Err("pose moves is a list of moves.".into()),
        _ => own.then_some(op).into_iter().collect(),
    };
    for one in given {
        for made in read_move(one, op, &moves, first)? {
            let pins = named(&made);
            let same = |old: &Value| {
                (old["start"].as_f64().unwrap_or(0.0) - made["start"].as_f64().unwrap_or(0.0)).abs()
                    < 1e-3
                    && named(old).iter().any(|pin| pins.contains(pin))
            };
            moves.retain(|old| !same(old));
            moves.push(made);
            moves.sort_by(|a, b| start_of(a).total_cmp(&start_of(b)));
        }
    }
    kept.insert("moves".into(), json!(moves));
    Ok(())
}

fn start_of(one: &Value) -> f64 {
    one["start"].as_f64().unwrap_or(0.0)
}

fn poses_of(one: &Value) -> Vec<&Map<String, Value>> {
    let list = one["poses"].as_array().map_or(&[][..], Vec::as_slice);
    list.iter().filter_map(Value::as_object).collect()
}

fn named(one: &Value) -> Vec<&String> {
    poses_of(one).into_iter().flat_map(Map::keys).collect()
}

/// One move as it is kept: `{start, duration, easing?, loop?, until?, poses:[..]}`. A list of poses
/// without `loop` is one move after the other.
fn read_move(one: &Value, op: &Value, had: &[Value], first: f64) -> Result<Vec<Value>, String> {
    let fields = one.as_object().ok_or("pose moves is a list of objects.")?;
    if !std::ptr::eq(one, op)
        && let Some(key) = fields.keys().find(|k| !MOVE_FIELDS.contains(&k.as_str()))
    {
        return Err(format!(
            "A move of pose has no field \"{key}\". Its own: {}.",
            MOVE_FIELDS.join(", ")
        ));
    }
    let round = one.get("loop") == Some(&json!(true));
    let poses: Vec<Value> = match (one.get("to"), one.get("poses")) {
        (Some(to), None | Some(Value::Null)) => vec![to.clone()],
        (None | Some(Value::Null), Some(Value::Array(list))) => list.clone(),
        _ => return Err("A move of pose has to:{pin: place} or poses:[{pin: place}, ...].".into()),
    };
    if poses.is_empty() || poses.iter().any(|p| !p.is_object()) {
        return Err("Each pose is {pin: place}, such as {handL:[40, 20]}.".into());
    }
    if round && poses.len() < 2 {
        return Err("loop:true goes round a list: poses:[{...}, {...}], two or more.".into());
    }
    let duration = number(one, "duration")?.unwrap_or(if round { 1.0 } else { 0.6 });
    if duration < 0.0 || round && duration < 0.05 {
        return Err("pose duration is seconds: 0 or more, and 0.05 or more for a loop.".into());
    }
    if let Some(easing) = one.get("easing").filter(|v| !v.is_null()) {
        EasingSpec::from_value(easing)?;
    }
    let until = number(one, "until")?;
    let mut start = match number(one, "start")? {
        Some(start) => start,
        None => {
            let mut last = first;
            for old in had {
                let end = if old["loop"] == json!(true) {
                    old["until"].as_f64().ok_or(
                        "This figure is in a loop without an end: give the new move a start, or the loop an until.",
                    )?
                } else {
                    start_of(old) + old["duration"].as_f64().unwrap_or(0.0)
                };
                last = f64::max(last, end);
            }
            last
        }
    };
    if start < 0.0 || until.is_some_and(|until| until <= start) {
        return Err("pose start is 0 or later, and until is after start.".into());
    }
    let mut keep = |poses: Vec<Value>| {
        let mut made = json!({ "start": round_ms(start), "duration": duration, "poses": poses });
        if round {
            made["loop"] = json!(true);
        }
        for key in ["easing", "until"] {
            if let Some(value) = one.get(key).filter(|v| !v.is_null()) {
                made[key] = value.clone();
            }
        }
        start += duration;
        made
    };
    Ok(if round {
        vec![keep(poses)]
    } else {
        poses.into_iter().map(|pose| keep(vec![pose])).collect()
    })
}

fn round_ms(t: f64) -> f64 {
    round(t, 4)
}

/// The pins, bones and moves as the figure's skeleton, with time counted from `zero`.
/// `wide` is the box's width over its height.
fn rig_of(kept: &Map<String, Value>, wide: f64, zero: f64) -> Result<Rig, String> {
    let to_box = |p: P| [p[0] / 100.0 * wide, p[1] / 100.0];
    let pins = kept.get("pins").and_then(Value::as_object);
    let pins = pins.filter(|p| !p.is_empty()).ok_or(
        "pose needs pins first: points of the figure in % of the layer's box, pins:{head:[52, 12], handL:[30, 48]}.",
    )?;
    if pins.len() > MOST_PINS {
        return Err(format!("pose takes at most {MOST_PINS} pins."));
    }
    let names: Vec<String> = pins.keys().cloned().collect();
    let known = names.join(", ");
    let find = |name: &str| {
        (names.iter().position(|n| n == name))
            .ok_or_else(|| format!("pose has no pin \"{name}\". Its pins: {known}."))
    };
    let mut rest = Vec::new();
    for (name, place) in pins {
        let p = pair(place)
            .ok_or_else(|| format!("The pin {name} is [x, y] in % of the layer's box."))?;
        rest.push(to_box(p));
    }
    let mut bones = Vec::new();
    for bone in kept
        .get("bones")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let ends = bone.as_array().filter(|b| b.len() == 2);
        let ends = ends.and_then(|b| Some((b[0].as_str()?, b[1].as_str()?)));
        let (a, b) = ends.ok_or("A bone is two pin names: [\"hip\", \"kneeL\"].")?;
        bones.push((find(a)?, find(b)?));
    }
    let mut leans = Vec::new();
    for (name, way) in (kept.get("bend").and_then(Value::as_object))
        .into_iter()
        .flatten()
    {
        let way = match way.as_str().unwrap_or("") {
            "left" => [-1.0, 0.0],
            "right" => [1.0, 0.0],
            "up" => [0.0, -1.0],
            "down" => [0.0, 1.0],
            _ => return Err("bend says which way a joint sticks out: {kneeL:\"left\"|\"right\"|\"up\"|\"down\"}.".into()),
        };
        leans.push((find(name)?, way));
    }
    let mut rig = Rig::new(names.clone(), rest, bones, &leans)?;
    for one in kept
        .get("moves")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let start = start_of(one) - zero;
        // `by` counts from where the pin is when the move begins.
        let now = rig.stance(start, None);
        let mut poses = Vec::new();
        for pose in poses_of(one) {
            let mut goals = vec![Goal::default(); names.len()];
            for (name, said) in pose {
                let pin = find(name)?;
                goals[pin] = goal(name, said, now.at[pin], &to_box)?;
            }
            poses.push(goals);
        }
        let easing = match one.get("easing") {
            Some(easing) => EasingSpec::from_value(easing)?,
            None => EasingSpec::Named("natural".into()),
        };
        rig.steps.push(Step {
            start,
            duration: one["duration"].as_f64().unwrap_or(0.0),
            easing,
            round: one["loop"] == json!(true),
            until: one["until"].as_f64().map(|t| t - zero),
            poses,
        });
    }
    Ok(rig)
}

/// What a pose says of one pin.
fn goal(name: &str, said: &Value, now: P, to_box: &dyn Fn(P) -> P) -> Result<Goal, String> {
    let wrong = || {
        format!(
            "{name} goes to [x, y] in % of the box, {{by:[dx, dy]}}, {{turn: degrees}} (with at:[x, y] or by for both), \"stay\" or \"rest\"."
        )
    };
    if let Some(word) = said.as_str() {
        return match word {
            "stay" => Ok(Goal {
                spot: Some(Spot::At(now)),
                turn: None,
            }),
            "rest" => Ok(Goal {
                spot: Some(Spot::Rest),
                turn: Some(Turn {
                    share: 1.0,
                    by: 0.0,
                }),
            }),
            _ => Err(wrong()),
        };
    }
    if let Some(p) = pair(said) {
        return Ok(Goal {
            spot: Some(Spot::At(to_box(p))),
            turn: None,
        });
    }
    let fields = said
        .as_object()
        .filter(|f| !f.is_empty())
        .ok_or_else(wrong)?;
    if fields
        .keys()
        .any(|k| !["at", "by", "turn"].contains(&k.as_str()))
    {
        return Err(wrong());
    }
    let mut out = Goal::default();
    if let Some(at) = fields.get("at") {
        out.spot = Some(Spot::At(to_box(pair(at).ok_or_else(wrong)?)));
    }
    if let Some(by) = fields.get("by") {
        let by = to_box(pair(by).ok_or_else(wrong)?);
        out.spot = Some(Spot::At([now[0] + by[0], now[1] + by[1]]));
    }
    if let Some(turn) = fields.get("turn") {
        out.turn = Some(Turn {
            // With a place, the angle is the one to keep; alone, it adds to the bone's own.
            share: if out.spot.is_some() { 0.0 } else { 1.0 },
            by: turn.as_f64().ok_or_else(wrong)?.to_radians(),
        });
    }
    Ok(out)
}

fn is_pose(animation: &Animation) -> bool {
    matches!(animation, Animation::Effect(e) if e.code.as_deref().is_some_and(|c| c.starts_with(MARK)))
}

/// The layer alone, at rest, in a scene of its own size, so its box fills the frame.
fn alone(doc: &Document, scene: &Scene, layer: &Layer) -> Document {
    let mut own = scene.clone();
    let mut inside = vec![layer.id.clone()];
    loop {
        let more: Vec<String> = (scene.layers.iter())
            .filter(|l| !inside.contains(&l.id))
            .filter(|l| l.parent_id.as_ref().is_some_and(|p| inside.contains(p)))
            .map(|l| l.id.clone())
            .collect();
        if more.is_empty() {
            break;
        }
        inside.extend(more);
    }
    own.layers.retain(|l| inside.contains(&l.id));
    for one in own.layers.iter_mut().filter(|l| l.id == layer.id) {
        one.parent_id = None;
        (one.x, one.y, one.z, one.rotation) = (0.0, 0.0, 0.0, 0.0);
        (one.scale_x, one.scale_y, one.skew_x, one.skew_y) = (1.0, 1.0, 0.0, None);
        (one.rotate_x, one.rotate_y, one.perspective) = (None, None, None);
        (one.stand, one.depth_cut, one.shadow, one.shadows) = (None, None, None, None);
        (one.opacity, one.visible, one.blend_mode) = (1.0, true, "normal".into());
        one.animations.retain(|a| {
            kino_ops::helpers::changes_speed(a) || matches!(a, Animation::Effect(_)) && !is_pose(a)
        });
    }
    (own.width, own.height) = (layer.width, layer.height);
    own.background = kino_schema::Paint::solid("transparent");
    let mut out = doc.clone();
    out.scenes = vec![own];
    out
}

/// How solid the layer is at rest. Several times when its clip still plays, so all of it is in.
fn shape_of(
    svc: &AgentService,
    doc: &Document,
    scene: &Scene,
    layer: &Layer,
    times: &[f64],
) -> Result<Shape, String> {
    let only = alone(doc, scene, layer);
    let draw = |scale: f64| -> Result<Shape, String> {
        let wide = (layer.width * scale).round().max(8.0) as usize;
        let tall = (layer.height * scale).round().max(8.0) as usize;
        let media = StageMedia::new(svc.media());
        let mut compositor = media
            .compositor(&only)
            .map_err(|e| format!("pose looks at the figure's shape, and kino's renderer could not start here ({e}). Nothing was changed."))?;
        let options = RenderFrameOptions {
            width: Some(wide as u32),
            height: Some(tall as u32),
            design: false,
            ..RenderFrameOptions::default()
        };
        let mut solid = vec![0.0f32; wide * tall];
        for time in times {
            let pixels = compositor
                .render_frame_rgba(&only, &scene.id, *time, &options, Some(&media))
                .map_err(|e| format!("pose could not draw {}: {e}", label(layer)))?;
            for (solid, pixel) in solid.iter_mut().zip(pixels.as_chunks::<4>().0) {
                *solid = solid.max(f32::from(pixel[3]) / 255.0);
            }
        }
        Ok(Shape {
            wide,
            tall,
            solid,
            scale: tall as f64,
        })
    };
    let longer = layer.width.max(layer.height);
    let first = draw(SEEN / longer)?;
    // A small figure in a wide box is looked at again, closer.
    let Some([l, t, r, b]) = first.ink() else {
        return Ok(first);
    };
    let share = (r - l).max(b - t) as f64 / first.wide.max(first.tall) as f64;
    if share < 0.75 {
        return draw((SEEN / longer / share.max(0.2)).min(2_000.0 / longer));
    }
    Ok(first)
}

/// The numbers the program reads (see `pose.wgsl`).
fn rows_of(rig: &Rig, shape: &Shape, wide: f64, end: f64) -> Result<(Vec<[f64; 4]>, f64), String> {
    let handles = rig.handles();
    if handles.len() > 64 {
        return Err("pose moves at most 64 bones and pins on one layer.".into());
    }
    let lines: Vec<[P; 2]> = handles
        .iter()
        .enumerate()
        .map(|(i, handle)| {
            let [a, b] = rig.line(*handle);
            // A foot or a head that turns by itself owns the end of the bone it hangs on.
            match (handle, handles.get(i + 1)) {
                (Handle::Bone(end), Some(Handle::Pin { pin, .. })) if pin == end => {
                    let way = sub(b, a);
                    [a, [a[0] + way[0] * 0.7, a[1] + way[1] * 0.7]]
                }
                _ => [a, b],
            }
        })
        .collect();
    let Cells {
        part,
        across,
        down,
        cells,
    } = weigh(shape, &lines, CELL_ROWS * 2).ok_or("pose found nothing to see in this layer at that time: give a start at which it is on screen.")?;
    let baked = rig.bake(end, KEY_ROWS);
    let keys_at = 3 + handles.len() * 2;
    let cells_at = keys_at + baked.keys.iter().map(Vec::len).sum::<usize>() * 2;
    let (from, long) = baked.repeats.unwrap_or((0.0, 0.0));
    let mut rows = vec![
        [handles.len() as f64, cells_at as f64, wide, 0.0],
        part,
        [across as f64, down as f64, from, long],
    ];
    let mut at = keys_at;
    for (i, (handle, keys)) in handles.iter().zip(&baked.keys).enumerate() {
        let known = !matches!(handle, Handle::Pin { turns: false, .. });
        let [a, b] = lines[i];
        rows.push([a[0], a[1], b[0], b[1]]);
        rows.push([at as f64, keys.len() as f64, f64::from(known), i as f64]);
        at += keys.len() * 2;
    }
    for (t, now, speed) in baked.keys.iter().flatten() {
        rows.push([*t, now[0], now[1], now[2]]);
        rows.push([0.0, speed[0], speed[1], speed[2]]);
    }
    let packed: Vec<[f64; 2]> = cells
        .iter()
        .map(|(ids, shares)| {
            let part = |w: f64| (w * 4095.0).round().clamp(0.0, 4095.0);
            let who = ids[0] + 64 * ids[1] + 4096 * ids[2];
            let first = part(shares[0]);
            [
                who as f64,
                first + 4096.0 * part(shares[1]).min(4095.0 - first),
            ]
        })
        .collect();
    for two in packed.chunks(2) {
        let second = two.get(1).unwrap_or(&two[0]);
        rows.push([two[0][0], two[0][1], second[0], second[1]]);
    }
    for value in rows.iter_mut().flatten() {
        *value = round(*value, 5);
    }
    Ok((rows, baked.slack))
}

fn edit(doc: &Document, ops: &[Value], fonts: Option<&FontRegistry>) -> Result<Document, String> {
    let ctx = OperationContext {
        fonts,
        ..OperationContext::default()
    };
    let applied = apply_operations(doc, ops, &ctx).map_err(|e| e.to_string())?;
    Ok(applied.document)
}

/// The list a layer's pose lives in. A copy of the layer that is posed again gets its own.
fn list_of(layer: &Layer) -> String {
    let id: String = layer
        .id
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(20)
        .collect();
    format!("pose_{id}")
}

/// The document without the pose of a layer, and without its list when nothing else reads it.
fn without(doc: &Document, scene: usize, layer: usize) -> Document {
    let mut out = doc.clone();
    let one = &mut out.scenes[scene].layers[layer];
    one.animations.retain(|a| !is_pose(a));
    if one
        .extra
        .remove(KEPT)
        .is_some_and(|kept| kept.to_string().contains("\"loop\":true"))
    {
        one.perpetual = None;
    }
    let list = list_of(one);
    let read = (out
        .scenes
        .iter()
        .flat_map(|s| &s.layers)
        .flat_map(|l| &l.animations))
    .any(|a| matches!(a, Animation::Effect(e) if e.data.values().any(|d| *d == list)));
    if !read && let Some(lists) = &mut out.data_lists {
        lists.remove(&list);
        if lists.is_empty() {
            out.data_lists = None;
        }
    }
    out
}

pub fn apply(
    svc: &AgentService,
    doc: &Document,
    op: &Value,
    fonts: Option<&FontRegistry>,
) -> Result<Reached, String> {
    let given = op.as_object().ok_or("pose is an object.")?;
    if let Some(key) = given.keys().find(|k| !FIELDS.contains(&k.as_str())) {
        return Err(format!(
            "pose has no field \"{key}\". Its own: {}.",
            FIELDS[5..].join(", ")
        ));
    }
    let id = op["sceneId"].as_str().unwrap_or("");
    let at = (doc.scenes.iter().position(|s| s.id == id)).ok_or("pose: no such scene.")?;
    let scene = &doc.scenes[at];
    let index = layer_index(scene, op, "pose")?;
    let layer = &scene.layers[index];
    let name = label(layer);
    if matches!(layer.layer_type, LayerType::Audio | LayerType::Camera) {
        return Err(format!("{name} is not a layer that is drawn."));
    }
    if op.get("remove") == Some(&json!(true)) {
        return Ok(Reached {
            document: without(doc, at, index),
            notes: vec![format!("pose: {name} stands as it was drawn again")],
        });
    }
    let (first, last) = kino_anim::playback::shown_range(layer, scene.duration)
        .ok_or_else(|| format!("{name} is never on screen."))?;
    let kept = layer.extra.get(KEPT).and_then(Value::as_object);
    let mut kept = kept.cloned().unwrap_or_default();
    add_to(&mut kept, op, first)?;
    let wide = layer.width.max(1.0) / layer.height.max(1.0);
    let starts = kept["moves"].as_array().into_iter().flatten().map(start_of);
    let zero = starts.fold(f64::INFINITY, f64::min);
    let moves = zero.is_finite();
    let zero = if moves { zero } else { first };
    let rig = rig_of(&kept, wide, zero)?;
    if zero >= scene.duration {
        return Err(format!(
            "pose starts at {zero} s, and the scene ends at {} s.",
            round(scene.duration, 3)
        ));
    }

    let plays = layer.layer_type == LayerType::Video && layer.media_freeze == MediaFreeze::None;
    let look = zero.clamp(first, (last - 0.02).max(first));
    let mut times = vec![look];
    if plays {
        times.extend([(look + last) * 0.5, (last - 0.05).max(look)]);
    }
    let shape = crate::shot_fix_ops::on_big_stack(|| shape_of(svc, doc, scene, layer, &times))?;
    let mut notes = Vec::new();
    let mut told = format!(
        "pose {name}: {} pins, {} bones",
        rig.names.len(),
        rig.bones.len()
    );

    let mut next = without(doc, at, index);
    if moves {
        let (rows, slack) = rows_of(&rig, &shape, wide, scene.duration - zero)?;
        let list = list_of(layer);
        let shutter = number(&Value::Object(kept.clone()), "shutter")?;
        let code = match shutter.filter(|s| *s > 0.0) {
            Some(s) => CODE.replacen(
                "//! still 0",
                &format!("//! still 0\n//! shutter {}", s.min(1.0)),
                1,
            ),
            None => CODE.to_string(),
        };
        let before = layer.animations.iter().position(is_pose);
        next = edit(
            &next,
            &[
                json!({ "type": "set_data", "sceneId": scene.id, "name": list, "rows": rows }),
                json!({ "type": "add_animation", "sceneId": scene.id, "layerId": layer.id,
                    "effect": "program", "name": NAME, "code": code,
                    "data": { "pose": list }, "start": zero }),
            ],
            fonts,
        )?;
        // It keeps its id and its place among the layer's other effects.
        let animations = &mut next.scenes[at].layers[index].animations;
        if let Some(before) = before
            && let Some(now) = animations.iter().position(is_pose)
        {
            let mut made = animations.remove(now);
            if let (Animation::Effect(made), Animation::Effect(old)) =
                (&mut made, &layer.animations[before])
            {
                made.id = old.id.clone();
            }
            animations.insert(before.min(animations.len()), made);
        }
        let count = rig.steps.len();
        told += &format!(
            ", {count} move{} from {} s{}",
            if count == 1 { "" } else { "s" },
            round(zero, 2),
            match rig.steps.iter().rfind(|s| s.round) {
                Some(s) => format!(
                    ", the last loop goes round every {} s",
                    round(s.duration, 2)
                ),
                None => String::new(),
            }
        );
        if slack > 8.0 {
            notes.push(
                "the moves are too many to keep them exact: use loop:true for what repeats, or split the scene".to_string(),
            );
        }
    } else {
        told += ", no move yet: send to:{...} or loop:true with poses";
    }
    let posed = &mut next.scenes[at].layers[index];
    posed.extra.insert(KEPT.into(), Value::Object(kept.clone()));
    // A figure that walks on may travel at one speed: eased, its feet would slide.
    if rig.steps.iter().any(|s| s.round && s.until.is_none()) {
        posed.perpetual = Some(true);
    }
    notes.insert(0, told);
    notes.extend(warnings(&rig, &kept, &shape));
    if plays {
        notes.push(format!(
            "{name} still plays under its pins, so they slide off it: freeze it with mediaFreeze"
        ));
    }
    Ok(Reached {
        document: next,
        notes,
    })
}

/// What about the pins will not look right.
fn warnings(rig: &Rig, kept: &Map<String, Value>, shape: &Shape) -> Vec<String> {
    let mut out = Vec::new();
    let off: Vec<&str> = (rig.names.iter().zip(&rig.rest))
        .filter(|(_, p)| shape.nearest(**p).is_none_or(|(_, far)| far > 0.03))
        .map(|(name, _)| name.as_str())
        .collect();
    if !off.is_empty() {
        out.push(format!(
            "not on the figure: {}. Pins are in % of the layer's whole box",
            off.join(", ")
        ));
    }
    let guessed: Vec<&str> = (rig.straight().into_iter())
        .map(|pin| rig.names[pin].as_str())
        .filter(|name| kept.get("bend").is_none_or(|b| b.get(*name).is_none()))
        .collect();
    if !guessed.is_empty() {
        out.push(format!(
            "nearly straight, so which way it bends is a guess: {}. Say it with bend:{{{}:\"left\"}}",
            guessed.join(", "),
            guessed[0]
        ));
    }
    // A foot told to be farther than its leg is long stops short.
    let mut short: Vec<&str> = Vec::new();
    for step in &rig.steps {
        for (pin, _) in rig.names.iter().enumerate() {
            let Some(parent) = rig.parent[pin] else {
                continue;
            };
            let end = step.start + step.duration;
            for (i, pose) in step.poses.iter().enumerate() {
                let Some(Spot::At(p)) = pose[pin].spot else {
                    continue;
                };
                let share = i as f64 / step.poses.len() as f64;
                let t = if step.round {
                    end + step.duration * share
                } else {
                    end
                };
                // A bone alone turns toward its goal and keeps its length: that is no surprise.
                let far = length(sub(rig.stance(t, None).at[pin], p));
                if rig.parent[parent].is_some()
                    && far > 0.02
                    && !short.contains(&rig.names[pin].as_str())
                {
                    short.push(&rig.names[pin]);
                }
            }
        }
    }
    if !short.is_empty() {
        out.push(format!(
            "too far for the bones, so it stops short: {}",
            short.join(", ")
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_program_compiles_and_is_not_somebodys_own_look() {
        kino_program::check(CODE).expect("the pose program");
        assert!(CODE.starts_with(MARK));
    }

    #[test]
    fn rest_brings_the_figure_back_as_it_was_drawn() {
        let kept = json!({
            "pins": { "hip": [25.8, 62.5], "chest": [37.5, 61.1], "neck": [40.6, 55.6], "head": [44.5, 40.3],
                "sh": [36.3, 66.7], "knee": [35.8, 76.4], "toe": [35.5, 86.1] },
            "bones": [["hip", "chest"], ["chest", "neck"], ["neck", "head"], ["chest", "sh"], ["sh", "knee"], ["knee", "toe"]],
            "moves": [
                { "start": 0.5, "duration": 0.7, "poses": [{ "neck": { "turn": -10 }, "head": { "turn": -28 } }] },
                { "start": 2.0, "duration": 0.5, "poses": [{ "toe": [44, 66], "hip": { "by": [-0.6, 0.6] } }] },
                { "start": 4.0, "duration": 0.6, "poses": [{ "toe": "rest", "knee": "rest", "hip": "rest", "neck": "rest", "head": "rest" }] },
            ],
        });
        let rig = rig_of(kept.as_object().expect("kept"), 16.0 / 9.0, 0.5).expect("a figure");
        // The last frames on the way there must already be next to it: a joint that bent the wrong
        // way would jump.
        for t in [4.0999, 4.2] {
            for (now, rest) in rig.stance(t, None).at.iter().zip(&rig.rest) {
                assert!(length(sub(*now, *rest)) < 1e-3, "{t}: {now:?} {rest:?}");
            }
        }
    }

    #[tokio::test]
    async fn a_group_raises_its_arm_in_the_picture() {
        let _perf = crate::tests::perf_gate().read().await;
        if kino_render_gpu::GpuCompositor::new().is_err() {
            eprintln!("skipped: no GPU adapter here");
            return;
        }
        let dir = std::env::temp_dir().join(format!("kino-pose-{}", uuid::Uuid::new_v4()));
        let svc = AgentService::open(crate::ServiceConfig::new(&dir)).expect("svc");
        let mut doc = kino_schema::create_document();
        let mut scene = kino_schema::create_scene_with_id("s");
        (scene.width, scene.height, scene.duration) = (200.0, 200.0, 2.0);
        for (id, kind, [x, y, w, h]) in [
            ("puppet", LayerType::Group, [0.0, 0.0, 200.0, 200.0]),
            ("body", LayerType::Rectangle, [60.0, 80.0, 40.0, 100.0]),
            ("arm", LayerType::Rectangle, [90.0, 90.0, 90.0, 14.0]),
        ] {
            let mut layer = kino_schema::create_layer_with_id(kind, id);
            (layer.x, layer.y, layer.width, layer.height) = (x, y, w, h);
            layer.fill = kino_schema::Paint::solid("#ff0000");
            layer.parent_id = (id != "puppet").then(|| "puppet".to_string());
            scene.layers.push(layer);
        }
        doc.scenes = vec![scene];
        let op = json!({ "sceneId": "s", "layerId": "puppet", "duration": 0.5,
            "pins": { "hip": [40, 85], "chest": [40, 49], "shoulder": [51, 49], "hand": [88, 49] },
            "bones": [["hip", "chest"], ["shoulder", "hand"]], "to": { "hand": [51, 12] } });
        let draw = |shutter: f64, time: f64| {
            let mut op = op.clone();
            op["shutter"] = json!(shutter);
            let posed = apply(&svc, &doc, &op, None).expect("posed").document;
            let media = StageMedia::new(svc.media());
            let options = RenderFrameOptions {
                width: Some(200),
                height: Some(200),
                ..Default::default()
            };
            (media.compositor(&posed).expect("renderer"))
                .render_frame_rgba(&posed, "s", time, &options, Some(&media))
                .expect("a frame")
        };
        let red = |frame: &[u8], x: usize, y: usize| {
            let at = (y * 200 + x) * 4;
            frame[at] > 200 && frame[at + 1] < 60
        };
        let (first, last) = (draw(0.0, 0.0), draw(0.0, 1.0));
        assert!(
            red(&first, 160, 97) && !red(&first, 102, 40),
            "as drawn first"
        );
        assert!(!red(&last, 160, 97) && red(&last, 102, 40), "the arm is up");
        assert!(red(&last, 80, 170), "the body stays");
        // On its way the arm is a blur when the shutter is open.
        let soft = |frame: Vec<u8>| {
            let pixels = frame.as_chunks::<4>().0.iter();
            pixels.filter(|p| (40..215).contains(&p[1])).count()
        };
        let (sharp, blurred) = (soft(draw(0.0, 0.25)), soft(draw(1.0, 0.25)));
        assert!(blurred > sharp * 2, "{sharp} {blurred}");
        std::fs::remove_dir_all(dir).ok();
    }
}
