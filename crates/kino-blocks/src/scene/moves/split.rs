//! split-fields: the shot is shown as two one-hue fields side by side, divided by a rough brush
//! edge that drifts a little while the move plays.
//!
//! Two copies of the shot, each with a duotone that first stretches the shot's own light range
//! (normalize), the second one masked by a big rectangle whose edge is roughened and boils on
//! twos. The numbers that are guesses (edge size 72 px at 1080, detail 0.7, boil 12 a second,
//! blur 1.5 px, the dark field's midpoint 0.62 and contrast 1.8) were tuned by eye against one
//! reference still. Reduced motion: the edge holds still (no travel, no boil).
use super::fields::Input;
use super::kit::{DRIFT, FADE, effect, hide, motion, show, span};
use super::runner::{Behavior, Ctx, Finish, Part, Place};
use crate::BlocksError;
use crate::scene::values::{Fields, Object, create_layer, round, round_to, whole};
use kino_schema::LayerType;
use serde_json::{Value, json};

pub const SPLIT_FIELDS: Behavior = Behavior::new(split_fields);

/// The reference edit's green highlights and magenta shadows.
const DEFAULT_COLORS: [&str; 2] = ["#3BEA7A", "#E0308F"];
/// The edge's roughness seeds: each gives a different set of teeth.
const SEEDS: [u32; 6] = [3, 7, 11, 19, 29, 41];

/// `hex` mixed `share` of the way toward black or white, as uppercase hex.
fn mix(hex: &str, toward_white: bool, share: f64) -> String {
    let value = hex
        .get(1..7)
        .and_then(|digits| u32::from_str_radix(digits, 16).ok())
        .unwrap_or(0);
    let end = if toward_white { 255.0 } else { 0.0 };
    let channel = |shift: u32| {
        let own = f64::from((value >> shift) & 255);
        whole(own * (1.0 - share) + end * share) as u32
    };
    format!("#{:02X}{:02X}{:02X}", channel(16), channel(8), channel(0))
}

/// The duotone of a field: the first is dark (its color in the highlights), the second light.
pub fn field_tone(color: &str, dark: bool) -> Value {
    if dark {
        json!({ "shadowColor": mix(color, false, 0.78), "highlightColor": color,
            "midpoint": 0.62, "contrast": 1.8, "normalize": true })
    } else {
        json!({ "shadowColor": color, "highlightColor": mix(color, true, 0.88),
            "midpoint": 0.45, "contrast": 2, "normalize": true })
    }
}

/// The shot's fields as a copy of it needs them: everything but what names the layer or what the
/// move owns.
fn look_of(layer: &Object) -> Object {
    let mut look = layer.clone();
    for key in ["id", "name", "animations", "move", "parentId"] {
        look.remove(key);
    }
    look
}

/// One graded copy of the shot, shown only while the move plays.
fn add_copy(
    ctx: &mut Ctx,
    layer: &Object,
    part: &str,
    color: &str,
    dark: bool,
    place: Place,
) -> Result<Part, BlocksError> {
    let here = ctx.state_at(layer.string("id"), ctx.start)?;
    let mut fields = look_of(layer);
    fields.extend(object_of(json!({
        "x": here.x, "y": here.y, "scaleX": here.scale_x, "scaleY": here.scale_y,
        "name": if dark { "Dark field" } else { "Light field" },
        "role": "decor", "allowOverlap": true,
    })));
    if layer.string("type") == "video" {
        fields.insert("volume".into(), json!(0));
    }
    let kind: LayerType = serde_json::from_value(json!(layer.string("type")))
        .map_err(|error| BlocksError::InvalidInput(error.to_string()))?;
    let made = ctx.add_at(part, create_layer(kind, Value::Object(fields)), place, None);
    let (start, length) = (ctx.start, ctx.duration);
    let tone = effect(
        "Field tone",
        "duotone",
        span(start, length),
        FADE,
        Value::Null,
        field_tone(color, dark),
    );
    ctx.animate(made, "tone", tone);
    ctx.animate(made, "show", show(start));
    ctx.animate(made, "hide", hide(start + length));
    Ok(made)
}

fn object_of(value: Value) -> Object {
    crate::scene::values::object(value)
}

/// The mask: a rectangle far larger than the frame whose left edge passes through the split
/// point, turned by the angle about its own center (so the center sits off the edge).
struct Edge {
    turn: f64,
    box_width: f64,
    box_height: f64,
    height: f64,
}

impl Edge {
    fn new(width: f64, height: f64, angle: f64) -> Self {
        let turn = angle * std::f64::consts::PI / 180.0;
        Self {
            turn,
            box_width: whole(width * 2.4),
            box_height: whole(height * 2.4 + width * turn.sin().abs()),
            height,
        }
    }

    /// Where the mask's corner sits for an edge through `x`.
    fn at(&self, x: f64) -> Value {
        json!({
            "x": round_to(x + (self.box_width / 2.0) * self.turn.cos() - self.box_width / 2.0, 1),
            "y": round_to(
                self.height / 2.0 + (self.box_width / 2.0) * self.turn.sin() - self.box_height / 2.0,
                1,
            ),
        })
    }
}

/// How the edge is roughened: a brush edge with teeth that boil, or a straight one.
fn roughness(ctx: &mut Ctx, input: &Object) -> Object {
    if input.text("edge").unwrap_or("brush") != "brush" {
        return Object::new();
    }
    let scale = ctx.frame.scale();
    let mut rough = object_of(json!({
        "roughenSize": round_to(input.amount("roughness").unwrap_or(72.0) * scale, 1),
        "roughenDetail": 0.7,
        "roughenSeed": ctx.rng.pick(&SEEDS),
    }));
    if !ctx.reduced {
        rough.insert(
            "roughenBoil".into(),
            json!(input.amount("boil").unwrap_or(12.0)),
        );
    }
    rough.insert("blur".into(), json!(round_to(1.5 * scale, 1)));
    rough
}

fn split_fields(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let layer = ctx.named("layer")?;
    let (start, length) = (ctx.start, ctx.duration);
    let (width, height) = (ctx.frame.width, ctx.frame.height);
    let colors = input.texts("colors");
    let left = colors.first().copied().unwrap_or(DEFAULT_COLORS[0]);
    let right = colors.get(1).copied().unwrap_or(DEFAULT_COLORS[1]);
    let dark = add_copy(ctx, layer, "dark", left, true, Place::above(layer))?;
    let dark_id = ctx.id_of(dark);
    let light = add_copy(ctx, layer, "light", right, false, Place::Above(dark_id))?;

    let angle = input.amount("angle").unwrap_or(8.0);
    let edge = Edge::new(width, height, angle);
    let middle = (width * input.amount("split").unwrap_or(50.0)) / 100.0;
    let drift = if ctx.reduced {
        0.0
    } else {
        (input.amount("travel").unwrap_or(0.15) * width) / 2.0
    };
    let mut fields = object_of(json!({
        "name": "Split edge", "width": edge.box_width, "height": edge.box_height,
        "rotation": round_to(angle, 2), "fill": "#FFFFFF", "isMask": true, "role": "decor",
    }));
    fields.extend(object_of(edge.at(middle + drift)));
    fields.extend(roughness(ctx, input));
    let below = Place::Below(ctx.id_of(light));
    let mask = ctx.add_at(
        "mask",
        create_layer(LayerType::Rectangle, Value::Object(fields)),
        below,
        None,
    );
    if drift != 0.0 {
        let slide = motion(
            "Edge drift",
            span(start, length),
            DRIFT,
            edge.at(middle + drift),
            edge.at(middle - drift),
        );
        ctx.animate(mask, "drift", slide);
    }
    ctx.animate(mask, "show", show(start));
    ctx.animate(mask, "hide", hide(start + length));
    Ok(Finish::at(round(start + length)))
}
