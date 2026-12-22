//! `add_side` and `stand`: a place built from layers. `add_side` lays a floor, a wall or a ceiling
//! into the scene's depth; `stand` puts a figure on one with its feet on the ground, so nobody has
//! to work out where a turned layer goes. A camera layer looks at the result, and `fly_to` takes it
//! to one of them until that fills the frame (`camera_op`).

use kino_geom::camera::{CAMERA_DEFAULT_FOV_DEG, camera_focal_distance, camera_project_point};
use kino_geom::room::turn_in_room;
use kino_geom::tilt::TiltState;
use kino_ops::{OperationContext, apply_operations};
use kino_quality::check_view::ink_box;
use kino_schema::{Animation, Document, Layer, LayerType, Scene};
use kino_text::FontRegistry;
use serde_json::{Map, Value, json};

use crate::reach_ops::Reached;
use crate::refs::{RefKind, RefResolver};
use crate::track_op::{label, round};

pub const STAGE_OP_TYPES: &[&str] = &["add_side", "stand", "fly_to", "focus_on"];

const SIDES: &[&str] = &["floor", "ceiling", "back", "left", "right"];
/// What `add_side` reads itself; anything else it is given goes to the rectangle it makes.
const SIDE_FIELDS: &[&str] = &[
    "op", "type", "side", "at", "near", "far", "width", "tall", "bottom", "x", "layer", "layerId",
    "scene", "sceneId",
];
/// Set on an `add_side` whose layer was made for it, so its size is free.
const MADE: &str = "made";
const STAND_FIELDS: &[&str] = &[
    "op",
    "type",
    "layer",
    "layerId",
    "scene",
    "sceneId",
    "on",
    "at",
    "tall",
    "turn",
    "shadow",
    "color",
    "soft",
    "fall",
    "mirror",
    "mirrorBlur",
];
/// A ground this steep or steeper is a wall: nothing stands on it.
const STEEPEST: f64 = 0.35;
/// How close to its clip's edge a subject counts as cut off by it.
const AT_THE_EDGE: f64 = 0.985;

pub fn help(op_type: &str) -> Option<&'static str> {
    Some(match op_type {
        "add_side" => {
            "add_side {side:\"floor\"|\"ceiling\"|\"back\"|\"left\"|\"right\", at?, near?, far?, width?, tall?, bottom?, x?, layer?, name?, ...properties}: one side of a place that a camera layer looks into (add the camera first). Everything is in scene pixels, true to size at z 0; z grows away from the eye. at is the floor's or ceiling's y, the back wall's z, a side wall's x; near and far are the z where it begins and ends; bottom is a wall's lower edge; x a floor's or back wall's middle. It makes a rectangle that takes any property (fill) and a program; its top edge is the far one on a floor or ceiling. With layer it lays that text, picture or clip there instead, sized by width, tall or near to far. Two things in one plane: the later layer is on top."
        }
        "stand" => {
            "stand {layer, on?, at?:[x, z], tall?, turn?, shadow?:0.45, color?, soft?:0.12, fall?:[0.4, -0.5], mirror?:0, mirrorBlur?:0}: puts a layer's feet (a cut-out's subject, a word's ink, a shape's bottom) on a floor made with add_side, or on the ground of a place a program draws (fn solid), at its height there. at is where on the floor, tall its height in scene pixels (true to size at z 0, smaller farther off), turn degrees. on names the ground when there are several. It drops a shadow: fall is how far that reaches per pixel of height, to the right and (minus: back, away from the eye) along the floor; soft how much it blurs with height. mirror is how much of a reflection the floor shows. The receipt says where the feet land on the screen."
        }
        "fly_to" => crate::camera_op::FLY_HELP,
        "focus_on" => crate::camera_op::FOCUS_HELP,
        _ => return None,
    })
}

/// An `add_side` that lays no layer of its own as two ops: the rectangle, made like any other layer
/// (its name, look, seconds on screen and animations), and the `add_side` that puts it in place.
pub fn with_its_layer(raw: &Value, resolver: &RefResolver) -> Option<[Value; 2]> {
    let given = raw.as_object()?;
    let word = given.get("op").or_else(|| given.get("type"))?.as_str()?;
    if crate::translate::known_op(word)? != "add_side"
        || given.contains_key("layer")
        || given.contains_key("layerId")
    {
        return None;
    }
    let side = given.get("side").and_then(Value::as_str)?;
    let id = uuid::Uuid::new_v4().to_string();
    let (mut place, mut layer) = (Map::new(), Map::new());
    for (key, value) in given {
        if key == "scene" || key == "sceneId" {
            layer.insert(key.clone(), value.clone());
        }
        let own = SIDE_FIELDS.contains(&key.as_str());
        let to = if own { &mut place } else { &mut layer };
        to.insert(key.clone(), value.clone());
    }
    place.insert("layer".into(), json!(id));
    place.insert(MADE.into(), json!(true));
    if !layer.contains_key("name") {
        let mut name = side.to_string();
        let mut n = 2;
        while resolver.layer_name_taken(&name) {
            name = format!("{side} {n}");
            n += 1;
        }
        layer.insert("name".into(), json!(name));
    }
    layer.insert("op".into(), json!("add_layer"));
    layer.insert("layerType".into(), json!("rectangle"));
    let props = layer.entry("properties").or_insert_with(|| json!({}));
    if let Some(props) = props.as_object_mut() {
        props.insert("id".into(), json!(id));
    }
    Some([Value::Object(layer), Value::Object(place)])
}

/// Resolves the ground that `stand` names and the camera that `fly_to` and `focus_on` move.
pub fn prepare(obj: &mut Map<String, Value>, resolver: &RefResolver) -> Result<(), String> {
    for key in ["on", "camera"] {
        if let Some(named) = obj.get(key).and_then(Value::as_str) {
            let id = resolver.resolve(named, RefKind::Layer);
            obj.insert(key.into(), json!(id.map_err(|e| e.message)?));
        }
    }
    Ok(())
}

/// A number of the op, or none when it is not given.
pub(crate) fn number(op: &Value, key: &str) -> Result<Option<f64>, String> {
    match op.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_f64().filter(|n| n.is_finite() && n.abs() <= 1e6) {
            Some(n) => Ok(Some(n)),
            None => Err(format!("{key} must be a number of scene pixels, not {v}.")),
        },
    }
}

fn size(op: &Value, key: &str) -> Result<Option<f64>, String> {
    match number(op, key)? {
        Some(n) if n < 1.0 => Err(format!("{key} must be more than 0.")),
        n => Ok(n),
    }
}

fn pair(op: &Value, key: &str, what: &str) -> Result<Option<[f64; 2]>, String> {
    let Some(given) = op.get(key).filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let two = given.as_array().filter(|a| a.len() == 2);
    let two = two.and_then(|a| Some([a[0].as_f64()?, a[1].as_f64()?]));
    two.map(Some)
        .ok_or_else(|| format!("{key} is {what}, not {given}."))
}

/// The scene and how far its first camera's eye is from z 0.
pub(crate) fn looked_at<'a>(doc: &'a Document, op: &Value) -> Result<(&'a Scene, f64), String> {
    let id = op.get("sceneId").and_then(Value::as_str).unwrap_or("");
    let scene = doc.scenes.iter().find(|s| s.id == id);
    let scene = scene.ok_or("No such scene.")?;
    let camera = scene
        .layers
        .iter()
        .find(|l| l.layer_type == LayerType::Camera && l.visible)
        .ok_or(
            "A place needs a camera to look into it. Put {op:\"add_layer\", type:\"camera\", name:\"cam\", properties:{camera:{fovDeg:45}}} before this in the same edit.",
        )?;
    let fov = camera
        .camera
        .as_ref()
        .map_or(CAMERA_DEFAULT_FOV_DEG, |c| c.fov_deg);
    Ok((scene, camera_focal_distance(scene.height, fov)))
}

/// Where a side goes: its middle, its size and how it is turned.
struct Place {
    middle: [f64; 3],
    /// Pixels of the scene along the layer's own right and down.
    size: [f64; 2],
    turn: [f64; 2],
}

/// `shape` is the size of the layer that is laid there, when it is not a new one.
fn place(op: &Value, scene: &Scene, eye: f64, shape: Option<[f64; 2]>) -> Result<Place, String> {
    let side = op.get("side").and_then(Value::as_str).unwrap_or("");
    let (w, h) = (scene.width, scene.height);
    let at = number(op, "at")?;
    let x = number(op, "x")?;
    let bottom = number(op, "bottom")?;
    let (near, far) = (number(op, "near")?, number(op, "far")?);
    let (width, tall) = (size(op, "width")?, size(op, "tall")?);
    // From the eye to well into the distance, or as far as the layer that is laid there reaches.
    let from = near.unwrap_or(if shape.is_some() { 0.0 } else { -eye });
    let to = far.unwrap_or(from.max(0.0) + 4.0 * w);
    if to <= from {
        return Err(format!(
            "far ({to}) must be deeper than near ({from}): z grows away from the eye."
        ));
    }
    // How much wider than the frame a side has to be to fill it at that depth, and some to spare.
    let seen = |z: f64| 1.5 * (1.0 + z.max(0.0) / eye);
    let refuse = |field: &str, why: &str| {
        if op.get(field).is_some_and(|v| !v.is_null()) {
            Err(format!("A {side} has no {field}: {why}"))
        } else {
            Ok(())
        }
    };
    // Along the depth, a laid layer keeps its shape: what is given sizes all of it.
    let scale = |[across, deep]: [f64; 2], length: Option<f64>, up: Option<f64>| {
        let share = width
            .map(|v| v / across)
            .or(up)
            .or(length.map(|v| v / deep));
        share.unwrap_or(1.0)
    };
    let span = near.and(far).map(|_| to - from);
    Ok(match side {
        "floor" | "ceiling" => {
            refuse("tall", "it is as long as near to far.")?;
            refuse("bottom", "at is its height (y).")?;
            let y = at.unwrap_or(if side == "floor" { h * 0.85 } else { 0.0 });
            let size = match shape {
                Some(own) => own.map(|v| v * scale(own, span, None)),
                None => [width.unwrap_or(w * seen(to)), to - from],
            };
            let z = shape.map_or((from + to) * 0.5, |_| from + size[1] * 0.5);
            Place {
                middle: [x.unwrap_or(w * 0.5), y, z],
                size,
                turn: [90.0, 0.0],
            }
        }
        "back" => {
            refuse("near", "at is how far off it is (z).")?;
            refuse("far", "at is how far off it is (z).")?;
            let z = at.unwrap_or(4.0 * w);
            let size = match shape {
                Some(own) => own.map(|v| v * scale(own, None, tall.map(|t| t / own[1]))),
                None => [width.unwrap_or(w * seen(z)), tall.unwrap_or(h * seen(z))],
            };
            let y = bottom.map_or(h * 0.5, |b| b - size[1] * 0.5);
            Place {
                middle: [x.unwrap_or(w * 0.5), y, z],
                size,
                turn: [0.0, 0.0],
            }
        }
        "left" | "right" => {
            refuse("x", "at is where it is (x).")?;
            let left = side == "left";
            let size = match shape {
                Some(own) => {
                    let share = tall.map(|t| t / own[1]).or(span.map(|s| s / own[0]));
                    own.map(|v| v * scale(own, None, share))
                }
                None => {
                    refuse("width", "it is as long as near to far.")?;
                    [to - from, tall.unwrap_or(h * 2.0)]
                }
            };
            let z = shape.map_or((from + to) * 0.5, |_| from + size[0] * 0.5);
            Place {
                middle: [
                    at.unwrap_or(if left { 0.0 } else { w }),
                    bottom.unwrap_or(h) - size[1] * 0.5,
                    z,
                ],
                size,
                turn: [0.0, if left { 90.0 } else { -90.0 }],
            }
        }
        _ => {
            return Err(format!(
                "side must be one of {}, not \"{side}\".",
                SIDES.join(", ")
            ));
        }
    })
}

pub(crate) fn edit(
    doc: &Document,
    op: Value,
    fonts: Option<&FontRegistry>,
) -> Result<Document, String> {
    let ctx = OperationContext {
        fonts,
        ..Default::default()
    };
    let applied = apply_operations(doc, &[op], &ctx).map_err(|e| e.to_string())?;
    Ok(applied.document)
}

pub(crate) fn animates(layer: &Layer, channel: &str) -> bool {
    layer.animations.iter().any(|a| match a {
        Animation::In(a) | Animation::Out(a) | Animation::Custom(a) => a.to.contains_key(channel),
        _ => false,
    })
}

/// Says which of a layer's animations go on moving what was just placed.
pub(crate) fn moved_by_animations(layer: &Layer) -> Option<String> {
    let mut named = vec![
        "x", "y", "z", "scaleX", "scaleY", "panDeg", "tiltDeg", "rollDeg",
    ];
    named.retain(|channel| animates(layer, channel));
    (!named.is_empty()).then(|| {
        format!(
            "{} still animates {}: those values count, not the new place",
            label(layer),
            named.join(", ")
        )
    })
}

/// Whether a program draws a place with depth in this layer (`fn solid`).
pub(crate) fn is_drawn_place(layer: &Layer) -> bool {
    layer.animations.iter().any(|animation| match animation {
        Animation::Effect(effect) if effect.enabled != Some(false) => {
            effect.code.as_deref().is_some_and(kino_program::is_place)
        }
        _ => false,
    })
}

/// Finds the `y` of the ground a layer of the scene draws: at a time, under `[x, z]`.
pub type Ground<'a> = &'a dyn Fn(&Scene, &Layer, f64, [f64; 2]) -> Result<Option<f64>, String>;

/// Measures the ground of a drawn place with the renderer.
pub fn measured(
    svc: &crate::AgentService,
    doc: &Document,
    (scene, layer): (&Scene, &Layer),
    time: f64,
    at: [f64; 2],
) -> Result<Option<f64>, String> {
    crate::shot_fix_ops::on_big_stack(|| {
        let media = crate::stage_media::StageMedia::new(svc.media());
        let found = media.compositor(doc).and_then(|mut compositor| {
            compositor.ground_under(doc, &scene.id, &layer.id, time, at, Some(&media))
        });
        found.map_err(|e| {
            format!(
                "The ground of {} could not be measured: {e}. Place the layer with its own y and z, and set stand:{{on:\"{}\"}} with update_layer.",
                label(layer),
                layer.id
            )
        })
    })
}

pub fn apply(
    doc: &Document,
    op: &Value,
    fonts: Option<&FontRegistry>,
    ground: Ground<'_>,
) -> Result<Reached, String> {
    match op.get("type").and_then(Value::as_str) {
        Some("stand") => stand(doc, op, fonts, ground),
        _ => add_side(doc, op, fonts),
    }
}

fn add_side(doc: &Document, op: &Value, fonts: Option<&FontRegistry>) -> Result<Reached, String> {
    let made = op.get(MADE).is_some();
    let mut given = op.as_object().into_iter().flatten().map(|(key, _)| key);
    if let Some(key) = given.find(|k| *k != MADE && !SIDE_FIELDS.contains(&k.as_str())) {
        return Err(format!(
            "add_side with layer only puts that layer in place: set \"{key}\" with update_layer."
        ));
    }
    let (scene, eye) = looked_at(doc, op)?;
    let id = op.get("layerId").and_then(Value::as_str).unwrap_or("");
    let layer = scene.layers.iter().find(|l| l.id == id);
    let layer = layer.ok_or("add_side: no such layer in this scene.")?;
    if matches!(layer.layer_type, LayerType::Audio | LayerType::Camera) {
        return Err(format!("{} is not a layer that is drawn.", label(layer)));
    }
    let shape = (!made).then(|| [layer.width.max(1.0), layer.height.max(1.0)]);
    let place = place(op, scene, eye, shape)?;
    let [width, height] = shape.unwrap_or(place.size);
    let mut props = json!({
        "x": round(place.middle[0] - width * 0.5, 2),
        "y": round(place.middle[1] - height * 0.5, 2),
        "z": round(place.middle[2], 2),
        "rotateX": place.turn[0],
        "rotateY": place.turn[1],
    });
    if made {
        props["width"] = json!(round(width, 2));
        props["height"] = json!(round(height, 2));
    } else {
        let share = round(place.size[0] / width, 4);
        props["scaleX"] = json!(share);
        props["scaleY"] = json!(share);
    }
    let [x, y, z] = place.middle.map(|v| v.round());
    let [long, deep] = place.size.map(|v| v.round());
    let mut notes = vec![format!(
        "{} {}: {long} x {deep} px, its middle at x {x}, y {y}, z {z}",
        op["side"].as_str().unwrap_or(""),
        label(layer),
    )];
    notes.extend(moved_by_animations(layer));
    let op = json!({ "type": "update_layer", "sceneId": scene.id, "layerId": layer.id, "properties": props });
    Ok(Reached {
        document: edit(doc, op, fonts)?,
        notes,
    })
}

/// A layer's middle and the way its face looks, as (a, b, c) of the plane through it.
fn plane(layer: &Layer) -> ([f64; 3], [f64; 3]) {
    let tilt = TiltState {
        rotate_x: layer.rotate_x.unwrap_or(0.0),
        rotate_y: layer.rotate_y.unwrap_or(0.0),
        ..TiltState::default()
    };
    let [x, y, z, _] = turn_in_room(&tilt).transform_vec4([0.0, 0.0, 1.0, 0.0]);
    let middle = [
        layer.x + layer.width * 0.5,
        layer.y + layer.height * 0.5,
        layer.z,
    ];
    (middle, [x, y, z])
}

/// The ground `op` names, the one the layer stands on now, or the only one there is.
fn ground_of<'a>(op: &Value, scene: &'a Scene, layer: &Layer) -> Result<&'a Layer, String> {
    let named = op.get("on").and_then(Value::as_str);
    let had = layer.stand.as_ref().map(|s| s.on.as_str());
    if let Some(id) = named.or(had) {
        let ground = scene.layers.iter().find(|l| l.id == id);
        let ground = ground.ok_or("on: no such layer in this scene.")?;
        if !is_drawn_place(ground) && plane(ground).1[1].abs() < STEEPEST {
            return Err(format!(
                "{} is upright, so nothing stands on it. To put something on a wall: {{op:\"add_side\", side:\"back\"|\"left\"|\"right\", layer:\"{}\", at, ...}}.",
                label(ground),
                label(layer)
            ));
        }
        return Ok(ground);
    }
    let level: Vec<&Layer> = scene
        .layers
        .iter()
        .filter(|l| {
            l.visible
                && l.id != layer.id
                && l.parent_id == layer.parent_id
                && (is_drawn_place(l) || plane(l).1[1].abs() >= STEEPEST)
        })
        .collect();
    match level[..] {
        [one] => Ok(one),
        [] => Err("There is no floor to stand on. Make one first: {op:\"add_side\", side:\"floor\", at:<y>}, or a layer whose program draws a place (`fn solid`).".into()),
        _ => Err(format!(
            "on: name the ground, there are several: {}.",
            level.iter().map(|l| label(l)).collect::<Vec<_>>().join(", ")
        )),
    }
}

/// What of the layer's box is the figure: the share of it from left, top, right and bottom, with
/// words for a side the clip cuts off. The feet are as low as the figure ever gets.
fn figure(layer: &Layer, fonts: Option<&FontRegistry>) -> ([f64; 4], Option<String>) {
    let whole = [0.0, 0.0, 1.0, 1.0];
    if layer.layer_type == LayerType::Text {
        let ink = ink_box(layer, fonts);
        let ink = ink.map(|r| {
            [
                r.x0 / layer.width.max(1.0),
                r.y0 / layer.height.max(1.0),
                r.x1 / layer.width.max(1.0),
                r.y1 / layer.height.max(1.0),
            ]
        });
        return (ink.unwrap_or(whole), None);
    }
    let path: Vec<[f64; 5]> = layer
        .extra
        .get("subjectPath")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    let Some(first) = path.first() else {
        return (whole, None);
    };
    let mut tops: Vec<f64> = path.iter().map(|p| p[2]).collect();
    tops.sort_by(f64::total_cmp);
    let feet = path.iter().map(|p| p[4]).fold(0.0, f64::max);
    let mostly =
        |cut: &dyn Fn(&[f64; 5]) -> bool| 2 * path.iter().filter(|p| cut(p)).count() > path.len();
    let cut: Vec<&str> = [
        ("bottom", mostly(&|p| p[4] >= AT_THE_EDGE)),
        ("left", mostly(&|p| p[1] <= 1.0 - AT_THE_EDGE)),
        ("right", mostly(&|p| p[3] >= AT_THE_EDGE)),
    ]
    .into_iter()
    .filter_map(|(side, cut)| cut.then_some(side))
    .collect();
    let words = (!cut.is_empty()).then(|| {
        format!(
            "its clip cuts {} off at the {}: use a shot that shows all of it, or keep that side out of the frame or behind something nearer",
            label(layer),
            cut.join(" and ")
        )
    });
    ([first[1], tops[tops.len() / 2], first[3], feet], words)
}

fn stand(
    doc: &Document,
    op: &Value,
    fonts: Option<&FontRegistry>,
    dug: Ground<'_>,
) -> Result<Reached, String> {
    let unknown = op.as_object().into_iter().flatten();
    let unknown = unknown.map(|(key, _)| key.as_str());
    if let Some(key) = unknown.into_iter().find(|k| !STAND_FIELDS.contains(k)) {
        return Err(format!(
            "stand has no field \"{key}\". Its own: {}.",
            STAND_FIELDS[6..].join(", ")
        ));
    }
    let (scene, _) = looked_at(doc, op)?;
    let id = op.get("layerId").and_then(Value::as_str);
    let id = id.ok_or("stand needs layer, the one to put on the ground.")?;
    let layer = scene.layers.iter().find(|l| l.id == id);
    let layer = layer.ok_or("stand: no such layer in this scene.")?;
    let ground = ground_of(op, scene, layer)?;
    let ([left, top, right, feet], cut) = figure(layer, fonts);

    let (w, h) = (layer.width.max(1.0), layer.height.max(1.0));
    let share = match size(op, "tall")? {
        Some(tall) => tall / ((feet - top).max(1e-3) * h),
        None => layer.scale_y.abs().max(1e-3),
    };
    let turn = number(op, "turn")?.or(layer.rotate_y).unwrap_or(0.0);
    let (sin, cos) = turn.to_radians().sin_cos();
    // From the layer's middle, where it is scaled and turned, to its feet.
    let to_feet = [
        ((left + right) * 0.5 - 0.5) * w * share * cos,
        (feet - 0.5) * h * share,
        ((left + right) * 0.5 - 0.5) * w * share * sin,
    ];
    let at = pair(op, "at", "[x, z]: across the floor and into the depth")?;
    let [x, z] = at.unwrap_or([layer.x + w * 0.5 + to_feet[0], layer.z + to_feet[2]]);
    let (middle, up) = plane(ground);
    let drawn = is_drawn_place(ground);
    let y = if drawn {
        // When the figure is there and the place too.
        let from = |l: &Layer| {
            kino_anim::playback::shown_range(l, scene.duration).map_or(0.0, |(from, _)| from)
        };
        let time = from(layer).max(from(ground));
        dug(scene, ground, time, [x, z])?.ok_or_else(|| {
            format!(
                "{} has no ground at x {}, z {} under the camera at {} s.",
                label(ground),
                x.round(),
                z.round(),
                round(time, 2)
            )
        })?
    } else {
        middle[1] - (up[0] * (x - middle[0]) + up[2] * (z - middle[2])) / up[1]
    };

    let mut stand = json!({ "on": ground.id });
    for key in ["shadow", "color", "soft", "mirror", "mirrorBlur"] {
        if let Some(value) = op.get(key).filter(|v| !v.is_null()) {
            stand[key] = value.clone();
        }
    }
    if let Some([x, y]) = pair(op, "fall", "[right, along the floor] per pixel of height")? {
        stand["fallX"] = json!(x);
        stand["fallY"] = json!(y);
    }
    let mut props = json!({
        "x": round(x - to_feet[0] - w * 0.5, 2),
        "y": round(y - to_feet[1] - h * 0.5, 2),
        "z": round(z - to_feet[2], 2),
        "rotateY": turn,
        "stand": stand,
    });
    if op.get("tall").is_some_and(|v| !v.is_null()) {
        props["scaleX"] = json!(round(share, 4).copysign(layer.scale_x));
        props["scaleY"] = json!(round(share, 4));
    }
    let tall = (feet - top) * h * share;
    let mut notes = vec![format!(
        "{} stands on {}: feet at x {}, y {}, z {}, {} px tall{}",
        label(layer),
        label(ground),
        x.round(),
        y.round(),
        z.round(),
        tall.round(),
        on_screen(scene, layer, [x, y, z], tall, fonts)
    )];
    let off = [x - middle[0], z - middle[2]];
    let reach = [
        ground.width * ground.scale_x.abs() * 0.5,
        ground.height * ground.scale_y.abs() * 0.5,
    ];
    if !drawn && (off[0].abs() > reach[0] || off[1].abs() > reach[1]) {
        notes.push(format!("that is past the edge of {}", label(ground)));
    }
    notes.extend(cut);
    notes.extend(moved_by_animations(layer));
    let op = json!({ "type": "update_layer", "sceneId": scene.id, "layerId": layer.id, "properties": props });
    Ok(Reached {
        document: edit(doc, op, fonts)?,
        notes,
    })
}

/// Where the feet are in the picture when the layer comes on, and how tall it looks there.
fn on_screen(
    scene: &Scene,
    layer: &Layer,
    [x, y, z]: [f64; 3],
    tall: f64,
    fonts: Option<&FontRegistry>,
) -> String {
    let from = kino_anim::playback::shown_range(layer, scene.duration).map_or(0.0, |r| r.0);
    let camera = kino_anim::scene_camera(scene, from, fonts);
    let Ok(Some(camera)) = camera else {
        return String::new();
    };
    let spot = |y| camera_project_point(&camera, scene.width, scene.height, x, y, z);
    match (spot(y), spot(y - tall)) {
        (Some(feet), Some(head)) => format!(
            " (on screen at {} s: feet at [{}, {}], {} px tall)",
            round(from, 2),
            feet.x.round(),
            feet.y.round(),
            (feet.y - head.y).hypot(feet.x - head.x).round()
        ),
        _ => format!(" (behind the camera at {} s)", round(from, 2)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kino_schema::create_layer_with_id;

    fn seen(layer: &Layer, share: [f64; 2]) -> [f64; 2] {
        [
            layer.x + layer.width * (0.5 + (share[0] - 0.5) * layer.scale_x),
            layer.y + layer.height * (0.5 + (share[1] - 0.5) * layer.scale_y),
        ]
    }

    #[test]
    fn a_figures_feet_land_on_the_floor_at_the_size_and_place_asked_for() {
        let mut doc = kino_schema::create_document();
        let scene = doc.scenes[0].id.clone();
        let mut figure = create_layer_with_id(LayerType::Image, "figure");
        (figure.name, figure.width, figure.height) = ("figure".into(), 400.0, 200.0);
        // It fills the clip from a quarter to half across, and down to 90%.
        let path = json!([[0.0, 0.25, 0.4, 0.5, 0.9], [1.0, 0.3, 0.4, 0.6, 0.85]]);
        figure.extra.insert("subjectPath".into(), path);
        doc.scenes[0].layers.push(figure);
        let mut slab = create_layer_with_id(LayerType::Rectangle, "floor");
        slab.name = "floor".into();
        doc.scenes[0].layers.push(slab);
        let floor = json!({ "type": "add_side", "sceneId": scene, "side": "floor", "at": 900,
            "near": 0, "far": 3000, "width": 5000, "layerId": "floor", "made": true });
        let refused = apply(&doc, &floor, None, &|_, _, _, [x, _]| Ok(Some(0.5 * x)))
            .err()
            .expect("no camera yet");
        assert!(refused.contains("add_layer"), "{refused}");

        let mut camera = create_layer_with_id(LayerType::Camera, "cam");
        camera.name = "cam".into();
        doc.scenes[0].layers.push(camera);
        doc = apply(&doc, &floor, None, &|_, _, _, [x, _]| Ok(Some(0.5 * x)))
            .expect("a floor")
            .document;
        let made = |doc: &Document, id: &str| {
            let mut layers = doc.scenes[0].layers.iter();
            layers.find(|l| l.id == id).cloned().expect("the layer")
        };
        let ground = made(&doc, "floor");
        assert_eq!((ground.y + ground.height * 0.5, ground.z), (900.0, 1500.0));
        assert_eq!(ground.rotate_x, Some(90.0));

        let op = json!({ "type": "stand", "sceneId": scene, "layerId": "figure",
            "at": [700, 1000], "tall": 300, "mirror": 0.2, "fall": [1.0, 0.0] });
        let done = apply(&doc, &op, None, &|_, _, _, [x, _]| Ok(Some(0.5 * x))).expect("it stands");
        let figure = made(&done.document, "figure");
        let [x, feet] = seen(&figure, [0.375, 0.9]);
        assert!(
            (x - 700.0).abs() < 0.1 && (feet - 900.0).abs() < 0.1,
            "{x} {feet}"
        );
        assert!((feet - seen(&figure, [0.375, 0.4])[1] - 300.0).abs() < 0.1);
        assert_eq!(figure.z, 1000.0);
        let stand = figure.stand.expect("it stands on the floor");
        assert_eq!(
            (stand.on.as_str(), stand.fall_x, stand.mirror),
            ("floor", 1.0, 0.2)
        );
        assert!(
            done.notes[0].contains("on screen at 0 s"),
            "{:?}",
            done.notes
        );

        // A program that draws a place is a ground however its own layer lies.
        let mut drawn = done.document.clone();
        let code = "fn solid(p: vec3f) -> f32 { return 900.0 - p.y; }";
        let effect = kino_anim::create_program_animation(
            code,
            Default::default(),
            &made(&doc, "cam"),
            4.0,
            "fx",
            &Default::default(),
        );
        let mut hills = create_layer_with_id(LayerType::Rectangle, "hills");
        hills.animations = vec![Animation::Effect(effect.expect("a program"))];
        drawn.scenes[0].layers.push(hills);
        let op = json!({ "type": "stand", "sceneId": scene, "layerId": "figure", "on": "hills",
            "at": [700, 1000] });
        let done_there = apply(&drawn, &op, None, &|_, _, _, [x, _]| Ok(Some(0.5 * x)))
            .expect("it stands on the hill")
            .document;
        let there = made(&done_there, "figure");
        assert!((seen(&there, [0.375, 0.9])[1] - 350.0).abs() < 0.1);

        // A picture goes on the left wall at its own shape, its lower edge where asked.
        let op = json!({ "type": "add_side", "sceneId": scene, "side": "left", "layerId": "figure",
            "at": 100, "near": 500, "tall": 400, "bottom": 800 });
        let wall = made(
            &apply(&doc, &op, None, &|_, _, _, [x, _]| Ok(Some(0.5 * x)))
                .expect("on the wall")
                .document,
            "figure",
        );
        assert_eq!(
            (wall.scale_x, wall.rotate_y, wall.z),
            (2.0, Some(90.0), 900.0)
        );
        assert_eq!(seen(&wall, [0.5, 1.0]), [100.0, 800.0]);

        // A side of its own is a layer like any other, then put in place.
        let raw =
            json!({ "op": "add_side", "side": "back", "at": 2000, "fill": "#123456", "start": 1 });
        let resolver = RefResolver::new(&doc, &crate::refs::empty_codes());
        let [layer, place] = with_its_layer(&raw, &resolver).expect("two ops");
        assert_eq!(
            (&layer["name"], &layer["start"]),
            (&json!("back"), &json!(1))
        );
        assert_eq!(layer["properties"]["id"], place["layer"]);
        assert!(place.get("fill").is_none() && layer.get("at").is_none());
    }
}
