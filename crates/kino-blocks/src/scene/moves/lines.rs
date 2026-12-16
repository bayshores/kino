//! Moves that draw lines: draw-on, a trim-paths draw-on that runs the stroke from its start to
//! its end and fades a filled shape in over the last part.
use super::fields::Input;
use super::kit::{Curve, entering, span};
use super::runner::{Behavior, Ctx, Finish};
use crate::BlocksError;
use crate::scene::style::easing_of;
use crate::scene::values::{Fields, Object, round, round_to};
use kino_geom::path::{Contour, CubicSegment, contour_lengths, parse_path, serialize_path};
use kino_geom::shapes::{EllipseSpec, ParametricShape, RectangleSpec, StarSpec, shape_path};
use serde_json::{Value, json};

/// The layer types a stroke can be trimmed on.
const DRAWABLE: [&str; 4] = ["rectangle", "ellipse", "star", "path"];

pub const DRAW_ON: Behavior = Behavior::new(draw_on);

/// A number field of a layer, or `fallback` when it has none.
fn number_or(layer: &Object, key: &str, fallback: f64) -> f64 {
    layer.get(key).and_then(Value::as_f64).unwrap_or(fallback)
}

/// The path of a path layer scaled from its own bounds to its box.
fn scaled_path(layer: &Object) -> Result<String, BlocksError> {
    let bounds = layer.get("pathBounds").and_then(Value::as_object);
    let ratio = |size: &str, bounds_size: &str| match bounds {
        Some(bounds) if bounds.number(bounds_size) > 0.0 => {
            layer.number(size) / bounds.number(bounds_size)
        }
        _ => 1.0,
    };
    let (sx, sy) = (ratio("width", "width"), ratio("height", "height"));
    let point = |[x, y]: [f64; 2]| [x * sx, y * sy];
    let contours = parse_path(layer.string("path")).map_err(geometry)?;
    let scaled: Vec<Contour> = contours
        .iter()
        .map(|contour| Contour {
            start: point(contour.start),
            closed: contour.closed,
            segments: contour
                .segments
                .iter()
                .map(|segment| CubicSegment {
                    c1: point(segment.c1),
                    c2: point(segment.c2),
                    end: point(segment.end),
                })
                .collect(),
        })
        .collect();
    serialize_path(&scaled).map_err(geometry)
}

fn geometry(error: kino_geom::GeomError) -> BlocksError {
    BlocksError::Recipe(error.to_string())
}

/// The path of a rectangle, ellipse or star layer as drawn.
fn shape_of(layer: &Object) -> Result<String, BlocksError> {
    let (width, height) = (layer.number("width"), layer.number("height"));
    let shape = match layer.string("type") {
        "rectangle" => ParametricShape::Rectangle(RectangleSpec {
            width,
            height,
            radius: layer.number("radius"),
            corner_radii: layer.rect("cornerRadii"),
        }),
        "ellipse" => ParametricShape::Ellipse(EllipseSpec {
            width,
            height,
            donut: layer.number("donut"),
            sweep: number_or(layer, "sweep", 1.0),
            start_angle: layer.number("startAngle"),
        }),
        _ => ParametricShape::Star(StarSpec {
            width,
            height,
            spikes: number_or(layer, "spikes", 5.0),
            star_thickness: number_or(layer, "starThickness", 0.382),
        }),
    };
    shape_path(&shape).map_err(geometry)
}

/// The longest contour of a shape layer as drawn (its path scaled to its box), in scene pixels.
fn drawn_length(layer: &Object) -> Result<f64, BlocksError> {
    let path = if layer.string("type") == "path" {
        scaled_path(layer)?
    } else {
        shape_of(layer)?
    };
    let scale =
        (number_or(layer, "scaleX", 1.0).abs() + number_or(layer, "scaleY", 1.0).abs()) / 2.0;
    let longest = contour_lengths(&path)
        .map_err(geometry)?
        .iter()
        .fold(0.0_f64, |longest, contour| longest.max(contour.length));
    Ok(longest * scale)
}

/// One color as #RRGGBB with its alpha set to 0: "#3a8" becomes "#33aa8800".
fn clear_color(color: &str) -> String {
    let digits: Vec<char> = color.chars().skip(1).collect();
    let full: Vec<char> = if digits.len() <= 4 {
        digits.iter().flat_map(|digit| [*digit, *digit]).collect()
    } else {
        digits
    };
    let rgb: String = full.iter().take(6).collect();
    format!("#{rgb}00")
}

/// A paint with its alpha set to 0; a gradient's stops each go clear.
fn clear(paint: &Value) -> Value {
    match paint {
        Value::String(color) => json!(clear_color(color)),
        other => {
            let mut cleared = other.clone();
            if let Some(stops) = cleared.get_mut("stops").and_then(Value::as_array_mut) {
                for stop in stops {
                    let color = stop.get("color").and_then(Value::as_str).map(clear_color);
                    if let (Some(color), Some(stop)) = (color, stop.as_object_mut()) {
                        stop.insert("color".into(), json!(color));
                    }
                }
            }
            cleared
        }
    }
}

/// Whether a layer has a fill to fade in: a gradient, or a hex color.
fn has_fill(layer: &Object) -> bool {
    if layer.get("fillEnabled") == Some(&Value::Bool(false)) {
        return false;
    }
    match layer.get("fill") {
        Some(Value::Object(_)) => true,
        Some(Value::String(color)) => {
            let digits = color.strip_prefix('#').unwrap_or_default();
            (3..=8).contains(&digits.len()) && digits.chars().all(|digit| digit.is_ascii_hexdigit())
        }
        _ => false,
    }
}

/// draw-on: the stroke runs on from its start to its end, then the fill fades in.
fn draw_on(ctx: &mut Ctx, _input: &Object) -> Result<Finish, BlocksError> {
    let layer = ctx.named("layer")?;
    let id = layer.string("id");
    let kind = layer.string("type");
    if !DRAWABLE.contains(&kind) {
        return ctx.refuse(format!(
            "layer: {id} is a {kind}; give a rectangle, ellipse, star or path layer (draw text with a text animation instead)."
        ));
    }
    if number_or(layer, "strokeWidth", 0.0) <= 0.0 {
        return ctx.refuse(format!(
            "layer: {id} has no stroke. Give it one first: update_layer {{layer:\"{id}\", properties:{{strokeWidth:4, stroke:\"#ffffff\"}}}}."
        ));
    }
    // Longer lines take longer, as a pen would: 0.4 s for a short tick, 1.2 s for a long route.
    let length = drawn_length(layer)?;
    let duration = ctx
        .dur
        .unwrap_or_else(|| round_to((length / (1400.0 * ctx.frame.scale())).clamp(0.4, 1.2), 2));
    let easing = Curve::Bezier(easing_of("move", ctx.style.feel.intensity));
    let draw = entering(
        "Draw on",
        span(ctx.start, duration),
        easing,
        json!({ "strokeEnd": number_or(layer, "strokeStart", 0.0) }),
        json!({ "strokeEnd": number_or(layer, "strokeEnd", 1.0) }),
    );
    ctx.animate_layer(layer, "layer", "draw", draw);
    if has_fill(layer) {
        let fill = layer.get("fill").cloned().unwrap_or_default();
        let fade = entering(
            "Fill in",
            span(ctx.start + duration * 0.6, duration * 0.4),
            easing,
            json!({ "fill": clear(&fill) }),
            json!({ "fill": fill }),
        );
        ctx.animate_layer(layer, "layer", "fill", fade);
    }
    Ok(Finish::at(round(ctx.start + duration)))
}
