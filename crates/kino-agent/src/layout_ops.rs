//! Layout ops `place`, `align`, `snap`, `distribute`, `stack` and `fit`. They
//! move layers by slot (the 6x6 grid over the safe area: "B2:E5", "center", ...) and by each other.
//! Boxes are measured as drawn, text by its font, so a layer lands where the picture shows it.
//! `prepare` checks the fields and resolves names while the edit is translated; `apply` measures
//! and moves the layers of a copy of the document.

use kino_blocks::scene::style::{Frame, type_floor};
use kino_blocks::{NAMED_SLOTS, frame_scale, parse_slot, safe_area, slot_box};
use kino_geom::RectEdges;
use kino_ops::{ALIGNMENT_IDS, alignment_distance, layer_world_box, move_layer_by_world_delta};
use kino_schema::{Document, Layer, LayerRole, LayerType, Scene, TextResize};
use kino_text::FontRegistry;
use serde_json::{Map, Value, json};

use crate::refs::{RefKind, RefResolver};
use crate::snap;
use crate::translate::TranslationError;

/// The sides of another layer that `place` takes.
const SIDES: [&str; 4] = ["below", "above", "left_of", "right_of"];

/// `library {topic:"op", name}` for these ops.
pub fn help(op_type: &str) -> Option<&'static str> {
    Some(match op_type {
        "place" => {
            "place {layers, below|above|left_of|right_of: <layer>, gap?, align?: start|center|end, offset?: [x, y]}: puts layers, as one group, next to another layer; kino measures both, so no pixel position is needed. gap is px between them (24 at 1080p); offset moves the result by px. Without align it lines up as the other layer sits: centered if that one is centered, else at its start. It is refused where it would leave the safe area, and names the sides with room. place {layers, slot, align?: left|center|right, valign?: top|middle|bottom, offset?} puts them in a slot (C2:E4, center, top-right). add_layer takes the same as place: {below: \"title\"}, in place of x and y."
        }
        "align" => {
            "align {layers, to: left|center|right|top|middle|bottom (or a list of two), within?: safe|frame|<slot>|<layer>}: lines each layer up with an edge or the center of the safe area (the default), the frame, a slot or a layer."
        }
        "snap" => {
            "snap {layers, to?: auto|<layer>, reach?}: moves each layer onto the nearest edge or center it nearly shares with another layer on screen or the middle of the frame (to: only that layer), across and down. One further than reach (24 px at 1080p) stays where it is, and the receipt says so."
        }
        "distribute" => {
            "distribute {layers, axis?: x|y, within?}: equal gaps between 3 or more layers, keeping the first and last in place; with within (2 or more), from its start to its end."
        }
        "stack" => {
            "stack {layers, direction?: down|right, gap?, slot?, align?: start|center|end}: puts layers one after another in the order given, from the first layer's place or the slot's corner."
        }
        "fit" => {
            "fit {layers, into?: safe|frame|<slot>|<layer>}: shrinks layers that do not fit (text by its width, then its font size, never below the readable minimum) and moves them inside."
        }
        _ => return None,
    })
}

/// A slot ("B2:E5", "center", "slot:top-left") without its `slot:` prefix, or `None`.
fn slot_name(value: &str) -> Option<&str> {
    let bare = match value.get(..5) {
        Some(head) if head.eq_ignore_ascii_case("slot:") => &value[5..],
        _ => value,
    };
    parse_slot(bare).is_ok().then_some(bare)
}

/// The pixel box of a slot: a slot name or `{x, y, width, height}`.
fn slot_rect(width: f64, height: f64, value: &Value) -> Result<RectEdges, String> {
    if let Some(record) = value.as_object() {
        let read = |key: &str| record.get(key).and_then(Value::as_f64).unwrap_or(f64::NAN);
        let (x, y, w, h) = (read("x"), read("y"), read("width"), read("height"));
        if ![x, y, w, h].iter().all(|n| n.is_finite()) || w <= 0.0 || h <= 0.0 {
            return Err(
                "A slot in pixels is {x, y, width, height} with a positive width and height."
                    .to_string(),
            );
        }
        return Ok(edges(x, y, w, h));
    }
    let text = match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    match slot_box(width, height, &text, 0.0) {
        Ok(rect) => Ok(edges(rect.x, rect.y, rect.width, rect.height)),
        Err(_) => {
            let names: Vec<&str> = NAMED_SLOTS.iter().map(|(name, _)| *name).collect();
            Err(format!(
                "Unknown slot \"{text}\". A slot is a cell such as C2, a range such as C2:E3 (columns A to F, rows 1 to 6, over the safe area), or one of {}.",
                names.join(", ")
            ))
        }
    }
}

fn edges(x: f64, y: f64, width: f64, height: f64) -> RectEdges {
    RectEdges {
        left: x,
        top: y,
        right: x + width,
        bottom: y + height,
    }
}

/// Rounds to the nearest integer (halves toward +infinity) for formatted notes.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

#[derive(Clone, Copy, PartialEq)]
enum Axis {
    X,
    Y,
}

impl Axis {
    fn low(self, b: &RectEdges) -> f64 {
        match self {
            Axis::X => b.left,
            Axis::Y => b.top,
        }
    }
    fn high(self, b: &RectEdges) -> f64 {
        match self {
            Axis::X => b.right,
            Axis::Y => b.bottom,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Axis::X => "x",
            Axis::Y => "y",
        }
    }
    /// A shift of `along` on this axis as (dx, dy).
    fn shift(self, along: f64, across: f64) -> (f64, f64) {
        match self {
            Axis::X => (along, across),
            Axis::Y => (across, along),
        }
    }
}

/// Resolves `within`/`into` region references (`safe`, `frame`, slot, record, or layer name).
fn prepare_region(
    obj: &mut Map<String, Value>,
    field: &str,
    resolver: &RefResolver,
) -> Result<(), String> {
    let Some(value) = obj.get(field) else {
        return Ok(());
    };
    let resolved = match value {
        Value::Object(_) => return Ok(()),
        Value::String(s) if s == "safe" || s == "frame" => return Ok(()),
        Value::String(s) => match slot_name(s) {
            Some(slot) => slot.to_string(),
            None => resolver.resolve(s, RefKind::Layer).map_err(|e| e.message)?,
        },
        _ => {
            return Err(
                "within/into is safe, frame, a slot such as B2:E5, or a layer.".to_string(),
            );
        }
    };
    obj.insert(field.to_string(), Value::String(resolved));
    Ok(())
}

/// `place`: one side of a layer, or a slot. Anything else is refused, never put somewhere else.
fn prepare_place(obj: &mut Map<String, Value>, resolver: &RefResolver) -> Result<(), String> {
    if ["around", "side", "follow"]
        .iter()
        .any(|key| obj.contains_key(*key))
    {
        return Err("place around a subject is not built in this version of kino. Look at the shot, then use a slot, below, above, left_of or right_of a layer, or on: face with of: the video.".to_string());
    }
    if !obj.contains_key("slot")
        && let Some(slot) = obj.remove("in")
    {
        obj.insert("slot".to_string(), slot);
    }
    let sides: Vec<&str> = SIDES
        .into_iter()
        .filter(|side| obj.contains_key(*side))
        .collect();
    if sides.len() + usize::from(obj.contains_key("slot")) != 1 {
        return Err("place needs one of below, above, left_of, right_of (a layer) or slot (such as C2:E4, center, top-right).".to_string());
    }
    let allowed: [&str; 3] = match sides.first() {
        Some(side) => {
            let name = obj[*side]
                .as_str()
                .ok_or_else(|| format!("{side} is a layer's name or code."))?;
            let id = resolver
                .resolve(name, RefKind::Layer)
                .map_err(|e| e.message)?;
            if obj["layerIds"]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|v| v == id.as_str()))
            {
                return Err("A layer cannot be placed next to itself.".to_string());
            }
            obj.insert((*side).to_string(), Value::String(id));
            // `align`'s own words mean the same here.
            let same = match (*side, obj.get("align").and_then(Value::as_str)) {
                ("below" | "above", Some("left")) | (_, Some("top")) => Some("start"),
                ("below" | "above", Some("right")) | (_, Some("bottom")) => Some("end"),
                (_, Some("middle")) => Some("center"),
                _ => None,
            };
            if let Some(same) = same {
                obj.insert("align".to_string(), json!(same));
            }
            ["start", "center", "end"]
        }
        None => {
            slot_rect(1920.0, 1080.0, &obj["slot"])?;
            ["left", "center", "right"]
        }
    };
    let one_of = |key: &str, words: [&str; 3]| match obj.get(key) {
        Some(value) if !words.iter().any(|word| value == *word) => Err(format!(
            "{key} is {}, {} or {} here.",
            words[0], words[1], words[2]
        )),
        _ => Ok(()),
    };
    one_of("align", allowed)?;
    if sides.is_empty() {
        one_of("valign", ["top", "middle", "bottom"])?;
    }
    if let Some(gap) = obj.get("gap")
        && !gap.as_f64().is_some_and(|g| (0.0..=4096.0).contains(&g))
    {
        return Err("gap is pixels, 0 or more; offset [x, y] moves either way.".to_string());
    }
    if let Some(offset) = obj.get("offset")
        && offset_of(offset).is_none()
    {
        return Err("offset is [x, y] in pixels, such as [0, -12].".to_string());
    }
    Ok(())
}

fn offset_of(value: &Value) -> Option<(f64, f64)> {
    let pair = value.as_array().filter(|pair| pair.len() == 2)?;
    let read = |v: &Value| v.as_f64().filter(|n| n.abs() <= 4096.0);
    Some((read(&pair[0])?, read(&pair[1])?))
}

fn moved_by(b: &RectEdges, (dx, dy): (f64, f64)) -> RectEdges {
    edges(b.left + dx, b.top + dy, b.right - b.left, b.bottom - b.top)
}

/// How far `b` runs out of `region`, in pixels, on its worst side.
fn outside(b: &RectEdges, region: &RectEdges) -> f64 {
    [
        region.left - b.left,
        region.top - b.top,
        b.right - region.right,
        b.bottom - region.bottom,
    ]
    .into_iter()
    .fold(0.0, f64::max)
}

/// Checks a layout op's fields once `layerIds` are resolved.
pub fn prepare(obj: &mut Map<String, Value>, resolver: &RefResolver) -> Result<(), String> {
    let op_type = obj
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if !obj.contains_key("layerIds")
        && let Some(single) = obj.remove("layerId")
    {
        obj.insert("layerIds".to_string(), Value::Array(vec![single]));
    }
    let count = obj
        .get("layerIds")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    if count == 0 || count > 50 {
        return Err(format!(
            "{op_type} needs layers: a list of 1 to 50 layer names or codes."
        ));
    }
    match op_type.as_str() {
        "place" => prepare_place(obj, resolver)?,
        "align" => {
            let to: Option<Vec<&str>> = match obj.get("to") {
                Some(Value::String(s)) => Some(vec![s.as_str()]),
                Some(Value::Array(items)) => items.iter().map(Value::as_str).collect(),
                _ => None,
            };
            let to = to.unwrap_or_default();
            if to.is_empty() || to.len() > 2 || !to.iter().all(|id| ALIGNMENT_IDS.contains(id)) {
                return Err("to is left, center, right, top, middle or bottom, or a list of two (such as [\"center\", \"middle\"]).".to_string());
            }
            prepare_region(obj, "within", resolver)?;
        }
        "snap" => {
            match obj.get("to") {
                None => {}
                Some(Value::String(s)) if s == "auto" => {
                    obj.remove("to");
                }
                Some(Value::String(s)) => {
                    let id = resolver.resolve(s, RefKind::Layer).map_err(|e| e.message)?;
                    obj.insert("to".to_string(), Value::String(id));
                }
                Some(_) => return Err("to is auto or a layer.".to_string()),
            }
            if let Some(reach) = obj.get("reach")
                && !reach
                    .as_f64()
                    .is_some_and(|r| r.is_finite() && (0.0..=4096.0).contains(&r))
            {
                return Err("reach is pixels, 0 or more.".to_string());
            }
        }
        "distribute" => {
            if let Some(axis) = obj.get("axis")
                && axis != "x"
                && axis != "y"
            {
                return Err("axis is x or y.".to_string());
            }
            prepare_region(obj, "within", resolver)?;
            if count < if obj.contains_key("within") { 2 } else { 3 } {
                return Err(
                    "distribute needs 3 or more layers (2 or more with within).".to_string()
                );
            }
        }
        "stack" => {
            if let Some(direction) = obj.get("direction")
                && direction != "down"
                && direction != "right"
            {
                return Err("direction is down or right.".to_string());
            }
            if let Some(align) = obj.get("align")
                && !["start", "center", "end"].iter().any(|a| align == *a)
            {
                return Err("align is start, center or end.".to_string());
            }
            if let Some(slot) = obj.get("slot") {
                slot_rect(1920.0, 1080.0, slot)?;
            }
            if let Some(gap) = obj.get("gap")
                && !gap
                    .as_f64()
                    .is_some_and(|g| g.is_finite() && (0.0..=4096.0).contains(&g))
            {
                return Err("gap is pixels, 0 or more.".to_string());
            }
        }
        "fit" => prepare_region(obj, "into", resolver)?,
        _ => {}
    }
    Ok(())
}

/// The layers of one scene, taken out of the document while they are measured and moved.
struct Layout<'a> {
    layers: &'a mut Vec<Layer>,
    scenes: &'a [Scene],
    fonts: Option<&'a FontRegistry>,
    width: f64,
    height: f64,
}

impl Layout<'_> {
    fn index(&self, id: &str) -> usize {
        self.layers.iter().position(|l| l.id == id).unwrap_or(0)
    }

    fn box_of(&self, id: &str) -> RectEdges {
        let layer = &self.layers[self.index(id)];
        layer_world_box(layer, self.layers, self.scenes, self.fonts)
    }

    fn shift(&mut self, id: &str, dx: f64, dy: f64) -> Result<(), String> {
        let index = self.index(id);
        let moved = move_layer_by_world_delta(&self.layers[index], self.layers, dx, dy)
            .map_err(|e| e.to_string())?;
        if let Some(moved) = moved {
            let layer = &mut self.layers[index];
            layer.x = moved.x;
            layer.y = moved.y;
            layer.animations = moved.animations;
        }
        Ok(())
    }

    fn gap(&self, obj: &Map<String, Value>) -> f64 {
        obj.get("gap")
            .and_then(Value::as_f64)
            .unwrap_or_else(|| js_round(24.0 * frame_scale(self.width, self.height)))
    }

    /// `within`/`into` as a box: the safe area (the default), the frame, a slot or a layer.
    fn region(&self, value: Option<&Value>) -> Result<RectEdges, String> {
        let safe = || {
            let s = safe_area(self.width, self.height);
            edges(s.x, s.y, s.width, s.height)
        };
        match value {
            None => Ok(safe()),
            Some(Value::String(s)) if s == "safe" => Ok(safe()),
            Some(Value::String(s)) if s == "frame" => Ok(edges(0.0, 0.0, self.width, self.height)),
            Some(Value::String(s)) if slot_name(s).is_some() => {
                slot_rect(self.width, self.height, &Value::String(s.clone()))
            }
            Some(record @ Value::Object(_)) => slot_rect(self.width, self.height, record),
            Some(Value::String(id)) if self.layers.iter().any(|l| &l.id == id) => {
                Ok(self.box_of(id))
            }
            Some(Value::String(id))
                if self
                    .scenes
                    .iter()
                    .any(|s| s.layers.iter().any(|l| &l.id == id)) =>
            {
                Err(format!("{id} is in another scene."))
            }
            Some(other) => Err(format!(
                "No layer \"{}\".",
                other
                    .as_str()
                    .map_or_else(|| other.to_string(), str::to_string)
            )),
        }
    }

    /// Puts the layers, as one group, next to another layer or in a slot.
    fn place(
        &mut self,
        scene: &Scene,
        obj: &Map<String, Value>,
        ids: &[String],
        notes: &mut Vec<String>,
    ) -> Result<String, String> {
        let boxes: Vec<RectEdges> = ids.iter().map(|id| self.box_of(id)).collect();
        let group = boxes.iter().skip(1).fold(boxes[0], |a, b| RectEdges {
            left: a.left.min(b.left),
            top: a.top.min(b.top),
            right: a.right.max(b.right),
            bottom: a.bottom.max(b.bottom),
        });
        let (width, height) = (group.right - group.left, group.bottom - group.top);
        let offset = obj.get("offset").and_then(offset_of).unwrap_or_default();
        let align = obj.get("align").and_then(Value::as_str);
        let names = self.called(ids);
        let side = SIDES.into_iter().find(|side| obj.contains_key(*side));
        let (by, beside, done) = if let Some(side) = side {
            let anchor_id = obj[side].as_str().unwrap_or("").to_string();
            let Some(anchor) = self.layers.iter().find(|l| l.id == anchor_id) else {
                return Err(format!("{anchor_id} is in another scene."));
            };
            let name = anchor.name.clone();
            let anchor = self.box_of(&anchor_id);
            let gap = self.gap(obj);
            // As the other layer sits: centered under a centered one, else at its start.
            let off_center = (anchor.left + anchor.right - self.width).abs() / 2.0;
            let to = |side: &str| {
                let down = side == "below" || side == "above";
                let natural = if !down || off_center <= self.width * 0.01 {
                    "center"
                } else {
                    "start"
                };
                let align = align.unwrap_or(natural);
                let across = |low: f64, high: f64, own_low: f64, size: f64| match align {
                    "start" => low - own_low,
                    "end" => high - size - own_low,
                    _ => (low + high - size) / 2.0 - own_low,
                };
                let (dx, dy) = if down {
                    (
                        across(anchor.left, anchor.right, group.left, width),
                        if side == "below" {
                            anchor.bottom + gap - group.top
                        } else {
                            anchor.top - gap - group.bottom
                        },
                    )
                } else {
                    (
                        if side == "right_of" {
                            anchor.right + gap - group.left
                        } else {
                            anchor.left - gap - group.right
                        },
                        across(anchor.top, anchor.bottom, group.top, height),
                    )
                };
                (dx + offset.0, dy + offset.1)
            };
            // Next to something inside the safe area it stays inside; else inside the frame.
            let safe = self.region(None)?;
            let (region, area) = if outside(&anchor, &safe) <= 1.0 {
                (safe, "the safe area")
            } else {
                (edges(0.0, 0.0, self.width, self.height), "the frame")
            };
            let over = |side: &str| outside(&moved_by(&group, to(side)), &region);
            let past = over(side);
            if past > 1.0 {
                let room: Vec<&str> = SIDES
                    .into_iter()
                    .filter(|other| *other != side && over(other) <= 1.0)
                    .collect();
                let instead = if room.is_empty() {
                    "No side of it has room: fit makes the layer smaller, or use a slot".to_string()
                } else {
                    format!("There is room {} it", room.join(" or ").replace('_', " "))
                };
                return Err(format!(
                    "place: {names} {} {name} would run {} px out of {area}. {instead}. For a place outside on purpose set x and y.",
                    side.replace('_', " "),
                    js_round(past)
                ));
            }
            let words = format!("place: {names} {} {name}", side.replace('_', " "));
            (to(side), Some(anchor_id), words)
        } else {
            let slot = slot_rect(self.width, self.height, &obj["slot"])?;
            let spare = |word: Option<&str>, low: f64, high: f64, size: f64| match word {
                Some("left" | "top") => low,
                Some("right" | "bottom") => high - size,
                _ => (low + high - size) / 2.0,
            };
            let valign = obj.get("valign").and_then(Value::as_str);
            let x = spare(align, slot.left, slot.right, width);
            let y = spare(valign, slot.top, slot.bottom, height);
            let name = obj["slot"]
                .as_str()
                .map_or_else(|| obj["slot"].to_string(), str::to_string);
            if width > slot.right - slot.left + 1.0 || height > slot.bottom - slot.top + 1.0 {
                notes.push(format!(
                    "place: larger than slot {name}; fit {{layers, into}} shrinks it"
                ));
            }
            let by = (x - group.left + offset.0, y - group.top + offset.1);
            (by, None, format!("place: {names} in slot {name}"))
        };
        let landed = moved_by(&group, by);
        for id in ids {
            self.shift(id, by.0, by.1)?;
        }
        // Cutting into something else is said; lying whole on a card or a picture is not.
        let hit: Vec<String> =
            snap::targets(scene, self.layers, self.scenes, self.fonts, &ids[0], ids)
                .into_iter()
                .filter(|t| t.id.is_some() && t.id != beside)
                .filter(|t| {
                    let w = landed.right.min(t.edges.right) - landed.left.max(t.edges.left);
                    let h = landed.bottom.min(t.edges.bottom) - landed.top.max(t.edges.top);
                    w > 1.0
                        && h > 1.0
                        && outside(&landed, &t.edges) > 1.0
                        && outside(&t.edges, &landed) > 1.0
                })
                .map(|t| t.name)
                .take(3)
                .collect();
        if !hit.is_empty() {
            notes.push(format!(
                "place: {names} now cuts into {}; another side, a larger gap or an offset clears it",
                hit.join(", ")
            ));
        }
        Ok(done)
    }

    /// The layers as the agent named them, not by the ids kino gave them.
    fn called(&self, ids: &[String]) -> String {
        let mut names = Vec::with_capacity(ids.len());
        for id in ids {
            let layer = self.layers.iter().find(|layer| layer.id == *id);
            names.push(layer.map_or(id.as_str(), |layer| layer.name.as_str()));
        }
        names.join(", ")
    }

    fn align(&mut self, obj: &Map<String, Value>, ids: &[String]) -> Result<String, String> {
        let region = self.region(obj.get("within"))?;
        let to: Vec<String> = match obj.get("to") {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect(),
            Some(Value::String(s)) => vec![s.clone()],
            _ => Vec::new(),
        };
        for alignment in &to {
            for id in ids {
                let (dx, dy) = alignment_distance(self.box_of(id), region, alignment)
                    .map_err(|e| e.to_string())?;
                self.shift(id, dx, dy)?;
            }
        }
        Ok(format!(
            "align {} {} of {}",
            ids.join(", "),
            to.join(" "),
            obj.get("within")
                .and_then(Value::as_str)
                .unwrap_or("the safe area")
        ))
    }

    fn snap(
        &mut self,
        scene: &Scene,
        obj: &Map<String, Value>,
        ids: &[String],
    ) -> Result<String, String> {
        let to = obj.get("to").and_then(Value::as_str);
        if let Some(to) = to {
            if ids.iter().any(|id| id == to) {
                return Err("snap: a layer cannot line up with itself.".to_string());
            }
            if !self.layers.iter().any(|l| l.id == to) {
                return Err(format!("{to} is in another scene."));
            }
        }
        let reach = obj
            .get("reach")
            .and_then(Value::as_f64)
            .unwrap_or_else(|| js_round(snap::REACH * frame_scale(self.width, self.height)));
        let mut done = Vec::new();
        for id in ids {
            // The layers snapped together line up with what was there, not with each other.
            let mut around = snap::targets(scene, self.layers, self.scenes, self.fonts, id, ids);
            if let Some(to) = to {
                around.retain(|t| t.id.as_deref() == Some(to));
                if around.is_empty() {
                    return Err(format!(
                        "snap: {id} cannot line up with {to}: it is a background, turned, hidden, in the same group chain, or never on screen with it. align {{within}} takes any layer."
                    ));
                }
            }
            let layer = &self.layers[self.index(id)];
            let lines: Vec<snap::Line> = snap::nearest(layer, self.box_of(id), &around)
                .into_iter()
                .flatten()
                .filter(|line| line.by.abs() <= reach)
                .collect();
            let name = layer.name.clone();
            if lines.is_empty() {
                done.push(format!(
                    "snap: {name} stays, nothing to line up with within {reach} px"
                ));
                continue;
            }
            let (mut dx, mut dy) = (0.0, 0.0);
            for line in &lines {
                if ["left", "center", "right"].contains(&line.align) {
                    dx = line.by;
                } else {
                    dy = line.by;
                }
            }
            let words: Vec<String> = lines.iter().map(snap::line_words).collect();
            self.shift(id, dx, dy)?;
            done.push(format!("snap: {name} on {}", words.join(" and ")));
        }
        Ok(done.join("; "))
    }

    fn distribute(&mut self, obj: &Map<String, Value>, ids: &[String]) -> Result<String, String> {
        let mut boxes: Vec<(String, RectEdges)> =
            ids.iter().map(|id| (id.clone(), self.box_of(id))).collect();
        let spread = |axis: Axis| {
            let high = boxes
                .iter()
                .map(|(_, b)| axis.high(b))
                .fold(f64::MIN, f64::max);
            let low = boxes
                .iter()
                .map(|(_, b)| axis.low(b))
                .fold(f64::MAX, f64::min);
            high - low
        };
        let axis = match obj.get("axis").and_then(Value::as_str) {
            Some("x") => Axis::X,
            Some("y") => Axis::Y,
            _ if spread(Axis::X) >= spread(Axis::Y) => Axis::X,
            _ => Axis::Y,
        };
        boxes.sort_by(|a, b| axis.low(&a.1).total_cmp(&axis.low(&b.1)));
        let region = match obj.get("within") {
            Some(value) => Some(self.region(Some(value))?),
            None => None,
        };
        let start = region.map_or_else(|| axis.low(&boxes[0].1), |r| axis.low(&r));
        let end = region.map_or_else(|| axis.high(&boxes[boxes.len() - 1].1), |r| axis.high(&r));
        let sizes: f64 = boxes.iter().map(|(_, b)| axis.high(b) - axis.low(b)).sum();
        let gap = (end - start - sizes) / (boxes.len() as f64 - 1.0);
        if gap < 0.0 {
            return Err(format!(
                "The layers are {} px long together, more than the {} px to spread them over; fit or stack them instead.",
                js_round(sizes),
                js_round(end - start)
            ));
        }
        let mut at = start;
        for (id, b) in &boxes {
            let (dx, dy) = axis.shift(at - axis.low(b), 0.0);
            self.shift(id, dx, dy)?;
            at += axis.high(b) - axis.low(b) + gap;
        }
        let order: Vec<&str> = boxes.iter().map(|(id, _)| id.as_str()).collect();
        Ok(format!(
            "distribute {} along {}, {} px apart",
            order.join(", "),
            axis.name(),
            js_round(gap)
        ))
    }

    fn stack(
        &mut self,
        obj: &Map<String, Value>,
        ids: &[String],
        notes: &mut Vec<String>,
    ) -> Result<String, String> {
        let down = obj
            .get("direction")
            .and_then(Value::as_str)
            .unwrap_or("down")
            == "down";
        let gap = self.gap(obj);
        let first = self.box_of(&ids[0]);
        let area = match obj.get("slot") {
            Some(slot) => Some(slot_rect(self.width, self.height, slot)?),
            None => None,
        };
        let (along, cross) = if down {
            (Axis::Y, Axis::X)
        } else {
            (Axis::X, Axis::Y)
        };
        let mut at = area.map_or_else(|| along.low(&first), |a| along.low(&a));
        let span = area.unwrap_or(first);
        let (cross_low, cross_high) = (cross.low(&span), cross.high(&span));
        let align = obj.get("align").and_then(Value::as_str).unwrap_or("start");
        for (index, id) in ids.iter().enumerate() {
            let b = self.box_of(id);
            let size = cross.high(&b) - cross.low(&b);
            let target = match align {
                "start" => cross_low,
                "end" => cross_high - size,
                _ => (cross_low + cross_high - size) / 2.0,
            };
            let across = if area.is_some() || align != "start" || index != 0 {
                target - cross.low(&b)
            } else {
                0.0
            };
            let (dx, dy) = along.shift(at - along.low(&b), across);
            self.shift(id, dx, dy)?;
            at += along.high(&b) - along.low(&b) + gap;
        }
        let used = at - gap;
        let slot = match obj.get("slot") {
            Some(Value::String(s)) => s.clone(),
            Some(other) => other.to_string(),
            None => String::new(),
        };
        if let Some(a) = area
            && used > along.high(&a) + 1.0
        {
            notes.push(format!(
                "stack: the layers run {} px past slot {slot}; fit or a larger slot fixes it.",
                js_round(used - along.high(&a))
            ));
        }
        Ok(format!(
            "stack {} {}, {gap} px apart",
            ids.join(", "),
            if down { "down" } else { "right" }
        ))
    }

    fn fit(&mut self, obj: &Map<String, Value>, ids: &[String]) -> Result<String, String> {
        let region = self.region(obj.get("into"))?;
        let room_w = region.right - region.left;
        let room_h = region.bottom - region.top;
        let floor = type_floor(Frame {
            width: self.width,
            height: self.height,
        });
        let fits =
            |b: &RectEdges| b.right - b.left <= room_w + 0.5 && b.bottom - b.top <= room_h + 0.5;
        let mut changed: Vec<&str> = Vec::new();
        for id in ids {
            let index = self.index(id);
            let mut b = self.box_of(id);
            if !fits(&b) {
                if self.layers[index].layer_type == LayerType::Text {
                    let layer = &self.layers[index];
                    let size = layer.font_size;
                    let headline = matches!(layer.role, Some(LayerRole::Headline | LayerRole::Cta))
                        || size >= floor.headline * 1.2;
                    let least = size.min(if headline { floor.headline } else { floor.body });
                    if layer.text_resize != TextResize::WidthHeight && b.right - b.left > room_w {
                        let per = (b.right - b.left) / layer.width.max(1.0);
                        self.layers[index].width = (room_w / per.max(1e-6)).floor();
                        b = self.box_of(id);
                    }
                    // A cap keeps a broken size (zero or less) from looping.
                    for _ in 0..400 {
                        let size = self.layers[index].font_size;
                        if fits(&b) || size <= least {
                            break;
                        }
                        self.layers[index].font_size = least.max((size * 0.94).floor());
                        b = self.box_of(id);
                    }
                    if !fits(&b) {
                        return Err(format!(
                            "{id} does not fit in {room_w}\u{00D7}{room_h} px even at {} px, the smallest readable size here. Give it a larger area or shorter text.",
                            self.layers[index].font_size
                        ));
                    }
                } else {
                    let scale = (room_w / (b.right - b.left)).min(room_h / (b.bottom - b.top));
                    let layer = &mut self.layers[index];
                    layer.width = (layer.width * scale).floor().max(1.0);
                    layer.height = (layer.height * scale).floor().max(1.0);
                    b = self.box_of(id);
                }
                changed.push(id);
            }
            let dx = if b.left < region.left {
                region.left - b.left
            } else if b.right > region.right {
                region.right - b.right
            } else {
                0.0
            };
            let dy = if b.top < region.top {
                region.top - b.top
            } else if b.bottom > region.bottom {
                region.bottom - b.bottom
            } else {
                0.0
            };
            self.shift(id, dx, dy)?;
        }
        Ok(format!(
            "fit {} into {}{}",
            ids.join(", "),
            obj.get("into")
                .and_then(Value::as_str)
                .unwrap_or("the safe area"),
            if changed.is_empty() {
                String::new()
            } else {
                format!("; resized {}", changed.join(", "))
            }
        ))
    }
}

/// Runs one layout op on a copy of `doc`: the next document and the receipt's notes.
pub fn apply(
    doc: &Document,
    op: &Value,
    fonts: Option<&FontRegistry>,
) -> Result<(Document, Vec<String>), String> {
    let obj = op
        .as_object()
        .ok_or_else(|| "A layout op must be a JSON object.".to_string())?;
    let op_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
    let ids: Vec<String> = obj
        .get("layerIds")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    if ids.is_empty() {
        return Err(format!(
            "{op_type} needs layers: a list of 1 to 50 layer names or codes."
        ));
    }
    // The layers an op names, all in one scene.
    let mut scene_index: Option<usize> = None;
    for id in &ids {
        let found = doc
            .scenes
            .iter()
            .position(|s| s.layers.iter().any(|l| &l.id == id))
            .ok_or_else(|| format!("No layer \"{id}\"."))?;
        if scene_index.is_some_and(|index| index != found) {
            return Err(format!("{op_type}: every layer must be in one scene."));
        }
        scene_index = Some(found);
    }
    let mut seen = std::collections::HashSet::new();
    if !ids.iter().all(|id| seen.insert(id.as_str())) {
        return Err(format!("{op_type}: a layer is named twice."));
    }
    let index = scene_index.unwrap_or(0);
    let mut next = doc.clone();
    let mut layers = std::mem::take(&mut next.scenes[index].layers);
    let mut notes = Vec::new();
    let done = {
        let mut layout = Layout {
            layers: &mut layers,
            scenes: &next.scenes,
            fonts,
            width: next.scenes[index].width,
            height: next.scenes[index].height,
        };
        match op_type {
            "place" => layout.place(&doc.scenes[index], obj, &ids, &mut notes),
            "align" => layout.align(obj, &ids),
            "snap" => layout.snap(&doc.scenes[index], obj, &ids),
            "distribute" => layout.distribute(obj, &ids),
            "stack" => layout.stack(obj, &ids, &mut notes),
            "fit" => layout.fit(obj, &ids),
            other => Err(format!("Unsupported layout op \"{other}\".")),
        }
    }?;
    notes.push(done);
    next.scenes[index].layers = layers;
    Ok((next, notes))
}

/// `add_layer {place: {below: "title", gap: 24}}`: the op without it, and what it says.
pub(crate) fn split_place(mut op: Value, kind: &str) -> (Value, Option<Value>) {
    if kind != "add_layer" {
        return (op, None);
    }
    let own = op.as_object_mut().and_then(|o| o.remove("place"));
    let inner = (op.get_mut("properties").and_then(Value::as_object_mut))
        .and_then(|properties| properties.remove("place"));
    (op, own.or(inner))
}

/// The `place` op for the layer `made`.
pub(crate) fn place_op(place: Value, made: Option<Value>) -> Result<Value, String> {
    let Value::Object(mut place) = place else {
        return Err("it is an object.".to_string());
    };
    place.insert("type".to_string(), json!("place"));
    place.insert("layers".to_string(), json!([made.unwrap_or_default()]));
    Ok(Value::Object(place))
}

/// What an `add_layer` with a wrong `place` answers.
pub(crate) fn place_refused(index: usize, op_type: &str, message: &str) -> TranslationError {
    TranslationError {
        index,
        op_type: Some(op_type.to_string()),
        message: format!("place: {message}"),
        fix_hint: Some("place: {below: \"title\", gap: 24}, or {slot: \"top-right\"}.".to_string()),
        suggestions: Vec::new(),
        example: None,
        suggested_fix: None,
    }
}

#[cfg(test)]
mod call_tests;
