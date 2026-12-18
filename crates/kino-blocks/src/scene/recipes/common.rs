//! Small pieces several recipes share: the headline size for a text's length, a logo (picture or
//! wordmark), a pill with text centered in it, and a card.
use crate::BlocksError;
use crate::formats::RectBox;
use crate::scene::build::{
    Context, Media, ShapeSpec, TextSpec, align_in, animation, image_layer, shape_layer, text_layer,
    text_width,
};
use crate::scene::runner::CopyField;
use crate::scene::values::{Fields, Object, length_of, whole};
use serde_json::{Value, json};

/// The small label over a headline, which kino no longer draws.
pub const RETIRED_KICKER: CopyField = CopyField::retired(
    "kicker",
    "kicker left out: a small label stacked over a headline reads as a template",
);

/// The type step a headline of this length starts at: short ones get the display size.
pub fn headline_step(text: &str) -> &'static str {
    match length_of(text) {
        0..=16 => "display",
        17..=34 => "h1",
        _ => "h2",
    }
}

/// The settings' align, or a seeded pick from `choices`.
pub fn align_of(
    ctx: &mut Context,
    settings: &Object,
    choices: &[&'static str],
) -> Result<&'static str, BlocksError> {
    ctx.used.insert("align");
    let Some(asked) = settings.get("align") else {
        return Ok(ctx.rng.pick(choices));
    };
    let found = choices.iter().find(|choice| asked == **choice).copied();
    found.ok_or_else(|| {
        let only = if choices.len() == 1 { " only" } else { "" };
        ctx.error(format!(
            "{} align is {}{only}.",
            ctx.recipe,
            choices.join(" or ")
        ))
    })
}

/// The settings' entrance style, or a seeded pick from `choices`. `named` ones are only taken
/// when asked for.
pub fn style_of(
    ctx: &mut Context,
    settings: &Object,
    choices: &[&'static str],
    named: &[&'static str],
) -> Result<&'static str, BlocksError> {
    ctx.used.insert("enter");
    let Some(asked) = settings.get("enter") else {
        return Ok(ctx.rng.pick(choices));
    };
    let mut offered: Vec<&'static str> = Vec::new();
    for style in choices.iter().chain(named) {
        if !offered.contains(style) {
            offered.push(style);
        }
    }
    let found = offered.iter().find(|style| asked == **style).copied();
    found.ok_or_else(|| {
        ctx.error(format!(
            "{} enter is one of {}.",
            ctx.recipe,
            offered.join(", ")
        ))
    })
}

/// `area` with another height.
pub fn tall(area: RectBox, height: f64) -> RectBox {
    RectBox { height, ..area }
}

/// `area` with `pad` pixels less on every side.
pub fn inset(area: RectBox, pad: f64) -> RectBox {
    RectBox::new(
        area.x + pad,
        area.y + pad,
        area.width - 2.0 * pad,
        area.height - 2.0 * pad,
    )
}

/// The picture of a logo fitted in `area`, centered.
pub fn logo_picture(picture: &Media, area: RectBox) -> Object {
    let mut layer = image_layer(picture, area, Some("logo"), Some("Logo"));
    align_in(&mut layer, area, "center");
    layer
}

/// A word in place of a logo picture.
pub fn wordmark(ctx: &Context, word: &str, area: RectBox) -> Result<Object, BlocksError> {
    text_layer(
        ctx,
        TextSpec {
            align: "center",
            max_lines: 2,
            name: Some("Wordmark"),
            ..TextSpec::new("logo", word, "logo", "display", area)
        },
    )
}

/// A rounded accent pill with text centered in it, in the background color.
pub struct Pill {
    pub shape: Object,
    pub label: Object,
    pad_y: f64,
}

/// What a pill holds.
pub struct PillSpec<'a> {
    pub text: &'a str,
    pub role: &'a str,
    pub step: &'a str,
    pub area: RectBox,
    pub pad_x: f64,
    pub pad_y: f64,
    pub uppercase: bool,
}

/// Makes a pill with its left edge at the area's.
pub fn pill_with_text(ctx: &Context, spec: PillSpec) -> Result<Pill, BlocksError> {
    let (pad_x, pad_y) = (ctx.px(spec.pad_x), ctx.px(spec.pad_y));
    let inner = RectBox {
        width: (spec.area.width - 2.0 * pad_x).max(10.0),
        ..spec.area
    };
    let mut label = text_layer(
        ctx,
        TextSpec {
            align: "center",
            color: "bg",
            max_lines: 1,
            uppercase: spec.uppercase,
            ..TextSpec::new(spec.role, spec.text, spec.role, spec.step, inner)
        },
    )?;
    let width = inner.width.min(text_width(ctx, &label)? + 6.0);
    label.put("width", width);
    let height = label.number("height") + 2.0 * pad_y;
    let area = RectBox::new(spec.area.x, spec.area.y, width + 2.0 * pad_x, height);
    let shape = shape_layer(
        ctx,
        ShapeSpec::new("Pill", area, "accent").radius(whole(height / 2.0)),
    );
    label.put("x", shape.number("x") + pad_x);
    label.put("y", shape.number("y") + pad_y);
    Ok(Pill {
        shape,
        label,
        pad_y,
    })
}

impl Pill {
    /// Puts the label back on the pill after the pill moved up or down.
    pub fn settle(&mut self) {
        self.label.put("y", self.shape.number("y") + self.pad_y);
    }
    /// Puts the pill in the middle of `area`, sideways.
    pub fn center_in(&mut self, area: RectBox) {
        let free = (area.width - self.shape.number("width")) / 2.0;
        let dx = area.x + free - self.shape.number("x");
        shift_x(&mut [&mut self.shape, &mut self.label], dx);
    }
}

/// Moves layers sideways.
pub fn shift_x(layers: &mut [&mut Object], dx: f64) {
    for layer in layers {
        let x = whole(layer.number("x") + dx);
        layer.put("x", x);
    }
}

/// The box around some layers.
pub fn bounds_of(layers: &[&Object]) -> RectBox {
    let least = |key: &str| {
        let all = layers.iter().map(|layer| layer.number(key));
        all.fold(f64::INFINITY, f64::min)
    };
    let most = |key: &str, size: &str| {
        let all = layers
            .iter()
            .map(|layer| layer.number(key) + layer.number(size));
        all.fold(f64::NEG_INFINITY, f64::max)
    };
    let (x, y) = (least("x"), least("y"));
    RectBox::new(x, y, most("x", "width") - x, most("y", "height") - y)
}

/// A card around `area` with room on every side.
pub fn card_around(ctx: &Context, area: RectBox) -> Object {
    let area = inset(area, -ctx.px(52.0));
    shape_layer(
        ctx,
        ShapeSpec::new("Card", area, "surface").radius(ctx.px(28.0)),
    )
}

/// How many decimals a number is written with.
pub fn decimals_of(value: f64) -> usize {
    let text = value.to_string();
    text.split_once('.').map_or(0, |(_, after)| after.len())
}

/// A number with thousands separators and at most four decimals.
pub fn format_number(value: f64, decimals: usize) -> String {
    let text = format!("{:.*}", decimals.min(4), value.abs());
    let (before, after) = text.split_once('.').unwrap_or((&text, ""));
    let mut written = String::new();
    if value < 0.0 {
        written.push('-');
    }
    for (index, digit) in before.chars().enumerate() {
        if index > 0 && (before.len() - index).is_multiple_of(3) {
            written.push(',');
        }
        written.push(digit);
    }
    if !after.is_empty() {
        written.push('.');
        written.push_str(after);
    }
    written
}

/// The step a counter through these values moves by: their last decimal.
pub fn step_for(values: &[f64]) -> f64 {
    let places = values.iter().map(|value| decimals_of(*value)).max();
    10f64.powi(-(places.unwrap_or(0).min(4) as i32))
}

/// A number counting up inside a text.
pub fn counter(duration: f64, easing: Value, from: f64, to: f64, step: f64) -> Object {
    let (from, to) = (json!(from), json!(to));
    let mut made = animation("Count up", "counter", 0.0, duration, easing, from, to);
    made.put("step", step);
    made
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_written_the_way_people_read_them() {
        assert_eq!(format_number(1234567.5, 1), "1,234,567.5");
        assert_eq!(format_number(-120.0, 0), "-120");
        assert_eq!((decimals_of(4.25), decimals_of(3.0)), (2, 0));
        assert_eq!(step_for(&[1.5, 2.25]), 0.01);
    }
}
