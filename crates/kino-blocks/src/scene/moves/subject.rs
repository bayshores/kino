//! A move's subject: what it pushes into, sweeps or hits, given as plain words or as one of the
//! scene's layers (text, picture, clip, path, shape or group).
use super::kit::{Curve, Point, center_of, effect, point, span, with};
use super::runner::{Ctx, Part, Place};
use super::text::{lay_out, plain_layer, resized};
use crate::BlocksError;
use crate::formats::RectBox;
use crate::scene::values::{Fields, Object, create_layer, object, round_to};
use kino_geom::{Affine2D, layer_matrix, path_bounds};
use kino_ops::grouping::layer_transform;
use kino_schema::{Layer, LayerType};
use serde_json::{Value, json};

const WHITE: &str = "#FFFFFF";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Plain words the move lays out itself.
    Words,
    Text,
    Image,
    Video,
    Path,
    /// A rectangle, ellipse or star.
    Shape,
    Group,
}

/// One of the scene's layers as a subject, read at one time.
#[derive(Debug, Clone)]
pub struct Seen<'a> {
    pub layer: &'a Object,
    pub kind: Kind,
    /// Where it is drawn, in its group's coordinates, its scale about its center applied.
    pub area: RectBox,
    /// The box it covers on screen in scene pixels, through every group around it.
    pub on_screen: RectBox,
    /// The middle of what it draws, in scene pixels.
    pub center: Point,
    /// The same point in its group's coordinates.
    pub local_center: Point,
    /// How the center was found: "lines", "path", "parts" or "box".
    pub center_from: &'static str,
    at: f64,
}

pub enum Subject<'a> {
    Words(String),
    Layer(Box<Seen<'a>>),
}

fn kind_of(name: &str) -> Option<Kind> {
    Some(match name {
        "text" => Kind::Text,
        "image" => Kind::Image,
        "video" => Kind::Video,
        "path" => Kind::Path,
        "group" => Kind::Group,
        "rectangle" | "ellipse" | "star" => Kind::Shape,
        _ => return None,
    })
}

fn union(boxes: impl IntoIterator<Item = RectBox>) -> Option<RectBox> {
    boxes.into_iter().reduce(|all, next| {
        let (left, top) = (all.x.min(next.x), all.y.min(next.y));
        let right = (all.x + all.width).max(next.x + next.width);
        let bottom = (all.y + all.height).max(next.y + next.height);
        RectBox::new(left, top, right - left, bottom - top)
    })
}

/// The axis-aligned box a local box covers once `matrix` maps it.
fn mapped(matrix: Affine2D, area: RectBox) -> RectBox {
    let corner = |right: f64, down: f64| {
        let at = matrix.transform_point(area.x + area.width * right, area.y + area.height * down);
        RectBox::new(at.x, at.y, 0.0, 0.0)
    };
    let corners = [
        corner(0.0, 0.0),
        corner(1.0, 0.0),
        corner(0.0, 1.0),
        corner(1.0, 1.0),
    ];
    union(corners).unwrap_or(area)
}

fn rounded(area: RectBox) -> RectBox {
    let cut = |value| round_to(value, 2);
    RectBox::new(cut(area.x), cut(area.y), cut(area.width), cut(area.height))
}

fn whole_box(state: &Layer) -> RectBox {
    RectBox::new(0.0, 0.0, state.width, state.height)
}

/// What a layer draws, in its own pixels: a text's lines, a path's outline, or None for its whole
/// box.
fn ink_of(ctx: &Ctx, state: &Layer) -> Result<Option<RectBox>, BlocksError> {
    if state.layer_type == LayerType::Text {
        let layout = lay_out(state, ctx.fonts)?;
        let lines = layout.lines.iter().filter(|line| line.width > 0.0);
        return Ok(union(lines.map(|line| {
            RectBox::new(
                line.x,
                line.y - line.ascent,
                line.width,
                line.ascent + line.descent,
            )
        })));
    }
    if state.layer_type != LayerType::Path || state.path.trim().is_empty() {
        return Ok(None);
    }
    let ink = path_bounds(&state.path)
        .map_err(|error| BlocksError::Recipe(format!("layer {}: {error}", state.id)))?;
    let share = |size: f64, drawn: Option<f64>| match drawn {
        Some(drawn) if drawn > 0.0 => size / drawn,
        _ => 1.0,
    };
    let bounds = state.path_bounds.as_ref();
    let across = share(state.width, bounds.map(|bounds| bounds.width));
    let down = share(state.height, bounds.map(|bounds| bounds.height));
    Ok(Some(RectBox::new(
        ink.x * across,
        ink.y * down,
        ink.width * across,
        ink.height * down,
    )))
}

impl<'a> Ctx<'a> {
    /// A layer as drawn at `time`: its own animations, and a text sized to its words.
    pub fn drawn_at(&self, id: &str, time: f64) -> Result<Layer, BlocksError> {
        Ok(resized(&self.state_at(id, time)?, self.fonts))
    }

    /// The matrix from a layer's own pixels to the scene: its groups' and its own transforms.
    fn to_scene(&self, id: &str, time: f64) -> Result<Affine2D, BlocksError> {
        let mut chain: Vec<&str> = self
            .parents(id)
            .iter()
            .map(|group| group.string("id"))
            .collect();
        chain.reverse();
        chain.push(id);
        let mut matrix = Affine2D::IDENTITY;
        for id in chain {
            let state = self.drawn_at(id, time)?;
            matrix = matrix.multiply(layer_matrix(&layer_transform(&state)));
        }
        Ok(matrix)
    }

    fn parts_of(&self, group: &'a str) -> impl Iterator<Item = &'a Object> + use<'a> {
        self.scene_layers().iter().filter(move |layer| {
            layer.get("parentId").and_then(Value::as_str) == Some(group)
                && layer.string("type") != "audio"
        })
    }

    /// The scene box of what a layer and its parts draw.
    fn drawn_box(&self, layer: &'a Object, time: f64) -> Result<Option<RectBox>, BlocksError> {
        let id = layer.string("id");
        if layer.string("type") == "group" {
            let mut boxes = Vec::new();
            for part in self.parts_of(id) {
                let hidden = part.get("visible") == Some(&json!(false));
                if !hidden && part.get("isMask") != Some(&json!(true)) {
                    boxes.extend(self.drawn_box(part, time)?);
                }
            }
            return Ok(union(boxes));
        }
        let state = self.drawn_at(id, time)?;
        let local = ink_of(self, &state)?.unwrap_or(whole_box(&state));
        Ok(Some(mapped(self.to_scene(id, time)?, local)))
    }

    /// The subject a field names: a layer's ID, or {text} for plain words the move lays out
    /// itself. Its box is read at `at`.
    pub fn subject(
        &mut self,
        input: &Value,
        field: &str,
        at: f64,
    ) -> Result<Subject<'a>, BlocksError> {
        if let Some(text) = input["text"].as_str()
            && input.get("id").is_none()
        {
            let text = text.trim();
            if text.is_empty() {
                return self.refuse(format!("{field}: give the words, or one of your layers."));
            }
            return Ok(Subject::Words(text.to_string()));
        }
        let Some(id) = input.as_str().or_else(|| input["id"].as_str()) else {
            return self.refuse(format!(
                "{field}: give a layer, or {{text}} for plain words."
            ));
        };
        let layer = self.layer(id, field)?;
        Ok(Subject::Layer(Box::new(self.seen(layer, field, at)?)))
    }

    /// One of the scene's layers as a subject at `at`.
    pub fn seen(&self, layer: &'a Object, field: &str, at: f64) -> Result<Seen<'a>, BlocksError> {
        let (id, name) = (layer.string("id"), layer.string("type"));
        let Some(kind) = kind_of(name) else {
            return self.refuse(format!(
                "{field}: {id} is a {name}; give a text, picture, clip, path, shape or group layer."
            ));
        };
        if layer.get("isMask") == Some(&json!(true)) {
            return self.refuse(format!(
                "{field}: {id} is a mask; give the layer it masks or the mask group."
            ));
        }
        let state = self.drawn_at(id, at)?;
        let matrix = self.to_scene(id, at)?;
        let on_screen = mapped(matrix, whole_box(&state));
        let ink = if kind == Kind::Group {
            self.drawn_box(layer, at)?
        } else {
            ink_of(self, &state)?.map(|local| mapped(matrix, local))
        };
        let center = center_of(ink.unwrap_or(on_screen));
        let group = match layer.get("parentId").and_then(Value::as_str) {
            Some(group) => self.to_scene(group, at)?,
            None => Affine2D::IDENTITY,
        };
        let local = group
            .inverse()
            .map_or(kino_geom::Point::new(center.x, center.y), |back| {
                back.transform_point(center.x, center.y)
            });
        let cut = |x: f64, y: f64| point(round_to(x, 2), round_to(y, 2));
        Ok(Seen {
            layer,
            kind,
            area: rounded(super::runner::drawn_box(&state)),
            on_screen: rounded(on_screen),
            center: cut(center.x, center.y),
            local_center: cut(local.x, local.y),
            center_from: match kind {
                _ if ink.is_none() => "box",
                Kind::Text => "lines",
                Kind::Path => "path",
                Kind::Group => "parts",
                _ => "box",
            },
            at,
        })
    }

    /// Adds a white copy of the subject as a mask (a mask shows the layer above it where it is
    /// white). A group's copy holds white copies of its parts. The copy has no animations: the
    /// move animates it. `parent`: a group the move made to hold it.
    pub fn mask_of(
        &mut self,
        seen: &Seen<'a>,
        part: &str,
        place: Place,
        parent: Option<Part>,
    ) -> Result<Part, BlocksError> {
        let copy = with(self.white_copy(seen.layer, seen.at)?, "isMask", true);
        let top = self.add_at(part, copy, place, parent);
        self.whiten(top, seen.layer);
        if seen.kind == Kind::Group {
            self.copy_parts(seen.layer.string("id"), top, part, seen.at, &mut 0)?;
        }
        Ok(top)
    }

    fn copy_parts(
        &mut self,
        group: &'a str,
        into: Part,
        part: &str,
        at: f64,
        count: &mut usize,
    ) -> Result<(), BlocksError> {
        for child in self.parts_of(group) {
            *count += 1;
            let mask = child.get("isMask") == Some(&json!(true));
            let copy = with(self.white_copy(child, at)?, "isMask", mask);
            let made = self.add_in(into, &format!("{part}-{count}"), copy);
            self.whiten(made, child);
            if child.string("type") == "group" {
                self.copy_parts(child.string("id"), made, part, at, count)?;
            }
        }
        Ok(())
    }

    // Keeps a picture's see-through parts and turns every other pixel white (lightness 1).
    fn whiten(&mut self, made: Part, source: &Object) {
        if !matches!(source.string("type"), "image" | "video") {
            return;
        }
        let white = effect(
            "Mask white",
            "hue-saturation",
            span(0.0, 0.001),
            Curve::Bezier([0.0, 0.0, 1.0, 1.0]),
            Value::Null,
            json!({ "lightness": 1.0 }),
        );
        self.animate(made, "white", with(white, "keepStill", "both"));
    }

    /// A copy of a layer as it is at `time`, white where it draws, with no animations.
    fn white_copy(&self, layer: &Object, time: f64) -> Result<Object, BlocksError> {
        let state = self.drawn_at(layer.string("id"), time)?;
        let kind = state.layer_type;
        let mut copy = plain_layer(&state);
        for key in ["id", "name", "animations", "parentId", "move", "shadow"] {
            copy.remove(key);
        }
        copy.extend(object(json!({
            "opacity": 1.0, "blendMode": "normal", "blur": 0.0, "role": "decor", "allowOverlap": true,
        })));
        match kind {
            LayerType::Group => {}
            LayerType::Image | LayerType::Video => copy.put("volume", 0.0),
            _ => {
                copy.remove("isMaskGroup");
                copy.put("fill", WHITE);
                if copy.number("strokeWidth") > 0.0 {
                    copy.put("stroke", WHITE);
                }
                // Sizes, fonts and spacing of styled words stay; their colors go.
                if let Some(Value::Array(ranges)) = copy.get_mut("textStyleRanges") {
                    ranges.retain_mut(|range| {
                        let Some(style) = range["style"].as_object_mut() else {
                            return false;
                        };
                        style.remove("fill");
                        style.values().any(|value| !value.is_null())
                    });
                }
            }
        }
        Ok(create_layer(kind, Value::Object(copy)))
    }
}
