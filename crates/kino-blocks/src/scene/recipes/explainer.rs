//! Explainer recipes: step-list, diagram-build, connector-draw, bar-chart-grow, line-chart-draw,
//! number-counter. Charts are drawn from the numbers given; nothing is made up.
use super::common::{
    align_of, counter, decimals_of, format_number, inset, step_for, style_of, tall,
};
use crate::BlocksError;
use crate::formats::{RectBox, split_columns, split_rows};
use crate::scene::build::{
    Context, Kind, Row, ShapeSpec, TextSpec, animation, column, shape_layer, text_layer, with_alpha,
};
use crate::scene::runner::{
    Built, CopyField, CopyKind, Definition, Enter, Extra, Given, MediaUse, Part, Promise, Slots,
};
use crate::scene::style::{duration_of, easing_of};
use crate::scene::values::{Fields, Object, create_layer, whole};
use kino_schema::LayerType;
use serde_json::{Value, json};

const FULL: Slots = Slots {
    landscape: "A1:F6",
    portrait: "A1:F6",
    square: "A1:F6",
};

/// A title across the top of the recipe's area, and the box under it.
struct Titled {
    title: Option<Object>,
    rest: RectBox,
}

fn titled(ctx: &Context, given: &Given, share: f64) -> Result<Titled, BlocksError> {
    let area = given.area;
    let Some(text) = given.text("title") else {
        return Ok(Titled {
            title: None,
            rest: area,
        });
    };
    let make = |share: f64| {
        let spec = TextSpec {
            max_lines: 2,
            ..TextSpec::new("title", text, "headline", "h2", given.top(share))
        };
        text_layer(ctx, spec)
    };
    // A long title in a narrow frame takes more of the height before it is called too long.
    let title = match make(share) {
        Err(BlocksError::TextTooLong(_)) => make((share * 1.6).min(0.4))?,
        made => made?,
    };
    let used = title.number("height") + ctx.px(44.0);
    Ok(Titled {
        title: Some(title),
        rest: RectBox::new(area.x, area.y + used, area.width, area.height - used),
    })
}

impl Titled {
    /// The title's part, and how the part after it enters: once the title is in, or at once.
    fn open(self, style: &str, gap: f64) -> (Vec<Part>, Enter) {
        match self.title {
            Some(title) => (
                vec![Part::new("title", title, Enter::at("fade-up", 0.0))],
                Enter::after(style, "title", gap),
            ),
            None => (Vec::new(), Enter::at(style, 0.0)),
        }
    }
}

/// The name of the part at `index`: the first is the main one.
fn nth(name: &str, index: usize) -> String {
    if index == 0 {
        String::new()
    } else {
        format!("{name}-{}", index + 1)
    }
}

/// An arrowhead pointing right or down with its tip at `tip`.
fn arrow_head(ctx: &Context, tip: (f64, f64), size: f64, down: bool) -> Object {
    let half = whole(size / 2.0);
    let (path, x, y) = if down {
        let path = format!("M0 0 L{size} 0 L{half} {size} Z");
        (path, tip.0 - half, tip.1 - size)
    } else {
        let path = format!("M0 0 L{size} {half} L0 {size} Z");
        (path, tip.0 - size, tip.1 - half)
    };
    create_layer(
        LayerType::Path,
        json!({
            "name": "Arrowhead", "path": path, "role": "decor", "fill": ctx.style.paint("accent"),
            "x": whole(x), "y": whole(y), "width": size, "height": size,
        }),
    )
}

/// A rounded box with an accent outline and a label centered in it.
fn node(ctx: &Context, area: RectBox, text: &str) -> Result<(Object, Object), BlocksError> {
    let shape = shape_layer(
        ctx,
        ShapeSpec::new("Node", area, "surface")
            .radius(ctx.px(22.0))
            .stroke("accent", ctx.px(3.0).max(2.0)),
    );
    let label = text_layer(
        ctx,
        TextSpec {
            align: "center",
            valign: "middle",
            max_lines: 3,
            ..TextSpec::new("label", text, "body", "h2", inset(area, ctx.px(22.0)))
        },
    )?;
    Ok((shape, label))
}

/// The line from one box to the next (or down to it), and its arrowhead.
struct Link {
    across: bool,
    thick: f64,
    head: f64,
    gap: f64,
}

impl Link {
    fn draw(&self, ctx: &Context, name: &str, from: RectBox, length: f64) -> (Object, Object) {
        let Self {
            across,
            thick,
            head,
            gap,
        } = *self;
        let drawn = length - 2.0 * gap - head * 0.6;
        let (x, y) = (from.x + from.width / 2.0, from.y + from.height / 2.0);
        let (room, tip) = if across {
            let start = from.x + from.width;
            (
                RectBox::new(start + gap, y - thick / 2.0, drawn, thick),
                (start + length - gap, y),
            )
        } else {
            let start = from.y + from.height;
            (
                RectBox::new(x - thick / 2.0, start + gap, thick, drawn),
                (x, start + length - gap),
            )
        };
        let line = shape_layer(
            ctx,
            ShapeSpec::new(name, room, "accent").radius(thick / 2.0),
        );
        (line, arrow_head(ctx, tip, head, !across))
    }

    fn enter(&self, after: &str, gap: f64, kind: Kind) -> Enter {
        let (style, anchor) = if self.across {
            ("grow-x", "left")
        } else {
            ("grow-y", "top")
        };
        Enter::after(style, after, gap).anchor(anchor).kind(kind)
    }
}

pub static STEP_LIST: Definition = Definition {
    name: "step-list",
    group: "explainer",
    about: "numbered steps enter one after another, each with an accent number badge",
    copy: &[
        CopyField::texts("items", 2, 5, 48, "the steps, 2 to 5 short lines").required(),
        CopyField::text("title", 48, "a title above the steps"),
    ],
    media: MediaUse::None,
    slots: FULL,
    still: false,
    build: step_list,
};

fn step_list(ctx: &mut Context, given: &Given) -> Result<Built, BlocksError> {
    let heading = titled(ctx, given, 0.22)?;
    let items = given.texts("items");
    let rows = split_rows(heading.rest, &vec![1.0; items.len()], ctx.px(22.0));
    let tallest = rows.iter().fold(0.0, |most: f64, row| most.max(row.height));
    let badge = ctx.px(84.0).min(tallest);
    let beside = badge + ctx.px(30.0);
    let step = |index: usize, size: Option<f64>| {
        let row = rows[index];
        let room = RectBox::new(row.x + beside, row.y, row.width - beside, row.height);
        let part = format!("step-{}", index + 1);
        let spec = TextSpec {
            size,
            valign: "middle",
            max_lines: 2,
            ..TextSpec::new(&part, items[index], "body", "h2", room)
        };
        text_layer(ctx, spec)
    };
    // Every step uses the size of the one that needs the smallest.
    let mut size = f64::INFINITY;
    for index in 0..items.len() {
        size = size.min(step(index, None)?.number("fontSize"));
    }
    let mut steps = Vec::with_capacity(items.len());
    for (index, row) in rows.iter().enumerate() {
        let text = step(index, Some(size))?;
        let middle = text.number("y") + text.number("height") / 2.0;
        let name = format!("Badge {}", index + 1);
        let room = RectBox::new(row.x, middle - badge / 2.0, badge, badge);
        let circle = shape_layer(ctx, ShapeSpec::ellipse(&name, room, "accent"));
        let written = (index + 1).to_string();
        let room = RectBox::new(row.x, 0.0, badge, badge);
        let mut number = text_layer(
            ctx,
            TextSpec {
                align: "center",
                color: "bg",
                max_lines: 1,
                weight: Some(700.0),
                ..TextSpec::new("number", &written, "caption", "label", room)
            },
        )?;
        number.put("y", whole(middle - number.number("height") / 2.0));
        steps.push((circle, number, text));
    }
    let motion = style_of(ctx, given.settings, &["fade-up", "slide-left"], &[])?;
    let (mut parts, opening) = heading.open("pop", -0.15);
    for (index, (circle, number, text)) in steps.into_iter().enumerate() {
        let part = format!("badge-{}", index + 1);
        // Each step arrives once the one before it is in, so they are read in turn.
        let enter = if index == 0 {
            opening.clone()
        } else {
            Enter::after("pop", &nth("step", index - 1), 0.2)
        };
        parts.push(Part::new(part.as_str(), circle, enter.kind(Kind::Small)));
        parts.push(Part::new(
            format!("number-{}", index + 1),
            number,
            Enter::with("fade", &part, 0.06),
        ));
        parts.push(Part::new(
            nth("step", index),
            text,
            Enter::with(motion, &part, 0.08),
        ));
    }
    let mut promises = Promise::usual();
    promises.push(Promise::main_before(nth("step", items.len() - 1)));
    Ok(Built {
        parts,
        promises,
        ..Built::default()
    })
}

pub static DIAGRAM_BUILD: Definition = Definition {
    name: "diagram-build",
    group: "explainer",
    about: "2 to 4 labeled boxes build one by one, joined by arrows that draw between them",
    copy: &[
        CopyField::texts("items", 2, 4, 24, "the boxes' labels, in order").required(),
        CopyField::text("title", 48, "a title above the diagram"),
    ],
    media: MediaUse::None,
    slots: FULL,
    still: false,
    build: diagram_build,
};

fn diagram_build(ctx: &mut Context, given: &Given) -> Result<Built, BlocksError> {
    let heading = titled(ctx, given, 0.2)?;
    let rest = heading.rest;
    let items = given.texts("items");
    let count = items.len();
    let across = rest.width > rest.height * 1.2;
    let length = ctx.px(if across { 96.0 } else { 70.0 });
    let link = Link {
        across,
        thick: ctx.px(6.0).max(4.0),
        head: ctx.px(24.0),
        gap: ctx.px(14.0),
    };
    // The last box (where the flow ends) is a little larger than the others.
    let weight = |index: usize| if index == count - 1 { 1.15 } else { 1.0 };
    let links = length * (count - 1) as f64;
    let total = (count - 1) as f64 + 1.15;
    let mut boxes = Vec::with_capacity(count);
    if across {
        let unit = (rest.width - links) / total;
        let tallest = rest.height.min(unit * 1.15 * 0.72);
        let mut x = rest.x;
        for index in 0..count {
            let width = unit * weight(index);
            let height = tallest * (weight(index) / 1.15);
            let y = rest.y + (rest.height - height) / 2.0;
            boxes.push(RectBox::new(x, y, width, height));
            x += width + length;
        }
    } else {
        let unit = ((rest.height - links) / total).min(ctx.px(260.0));
        let widest = rest.width.min(ctx.px(760.0) * 1.08);
        let mut y = rest.y + (rest.height - (unit * total + links)) / 2.0;
        for index in 0..count {
            let height = unit * weight(index);
            let width = if index == count - 1 {
                widest
            } else {
                widest * (1.0 / 1.08)
            };
            let x = rest.x + (rest.width - width) / 2.0;
            boxes.push(RectBox::new(x, y, width, height));
            y += height + length;
        }
    }
    let (mut parts, opening) = heading.open("scale", -0.15);
    for (index, area) in boxes.into_iter().enumerate() {
        let (shape, label) = node(ctx, area, items[index])?;
        let part = nth("box", index);
        let enter = if index == 0 {
            opening.clone()
        } else {
            Enter::after("scale", &format!("link-{index}"), -0.1)
        };
        parts.push(Part::new(part.as_str(), shape, enter));
        parts.push(Part::new(
            format!("label-{}", index + 1),
            label,
            Enter::with("fade-up", &part, 0.1),
        ));
        if index == count - 1 {
            break;
        }
        let (line, tip) = link.draw(ctx, "Link", area, length);
        let name = format!("link-{}", index + 1);
        parts.push(Part::new(
            name.as_str(),
            line,
            link.enter(&part, -0.05, Kind::Medium),
        ));
        parts.push(Part::new(
            format!("tip-{}", index + 1),
            tip,
            Enter::after("fade", &name, -0.08).kind(Kind::Small),
        ));
    }
    Ok(Built {
        parts,
        promises: vec![
            Promise::visible_by(format!("label-{count}")),
            Promise::inside_frame("label-1"),
        ],
        ..Built::default()
    })
}

pub static CONNECTOR_DRAW: Definition = Definition {
    name: "connector-draw",
    group: "explainer",
    about: "two labeled boxes appear, then an arrow draws from the first to the second with an optional label on it",
    copy: &[
        CopyField::text("from", 24, "the first box's label").required(),
        CopyField::text("to", 24, "the second box's label").required(),
        CopyField::text("label", 32, "a few words on the arrow"),
    ],
    media: MediaUse::None,
    slots: Slots {
        landscape: "A2:F5",
        portrait: "A1:F6",
        square: "A1:F6",
    },
    still: false,
    build: connector_draw,
};

fn connector_draw(ctx: &mut Context, given: &Given) -> Result<Built, BlocksError> {
    let area = given.area;
    let across = area.width > area.height * 1.2;
    let link = Link {
        across,
        thick: ctx.px(6.0).max(4.0),
        head: ctx.px(26.0),
        gap: ctx.px(18.0),
    };
    let (first, second) = if across {
        let width = area.width * 0.3;
        let height = (area.height * 0.6).min(ctx.px(240.0));
        let y = area.y + (area.height - height) / 2.0;
        (
            RectBox::new(area.x, y, width, height),
            RectBox::new(area.x + area.width - width, y, width, height),
        )
    } else {
        let width = area.width.min(ctx.px(700.0));
        let height = (area.height * 0.24).min(ctx.px(240.0));
        let x = area.x + (area.width - width) / 2.0;
        (
            RectBox::new(x, area.y, width, height),
            RectBox::new(x, area.y + area.height - height, width, height),
        )
    };
    let (from_box, from) = node(ctx, first, given.text("from").unwrap_or_default())?;
    let (to_box, to) = node(ctx, second, given.text("to").unwrap_or_default())?;
    let length = if across {
        second.x - first.x - first.width
    } else {
        second.y - first.y - first.height
    };
    let (line, tip) = link.draw(ctx, "Connector", first, length);
    let label = given
        .text("label")
        .map(|text| {
            let (x, y) = (line.number("x"), line.number("y"));
            let room = if across {
                let height = first.y - area.y + first.height / 2.0 - ctx.px(24.0);
                RectBox::new(x, area.y, line.number("width"), height)
            } else {
                let side = ctx.px(28.0);
                let width = area.x + area.width - x - side;
                RectBox::new(x + side, y, width, line.number("height"))
            };
            let spec = TextSpec::new("label", text, "caption", "label", room);
            let spec = if across {
                TextSpec {
                    align: "center",
                    valign: "bottom",
                    max_lines: 2,
                    ..spec
                }
            } else {
                TextSpec {
                    valign: "middle",
                    max_lines: 3,
                    ..spec
                }
            };
            text_layer(ctx, spec)
        })
        .transpose()?;
    let mut parts = vec![
        Part::new("from-box", from_box, Enter::at("scale", 0.0)),
        Part::new("from", from, Enter::with("fade-up", "from-box", 0.1)),
        Part::new("to-box", to_box, Enter::with("scale", "from-box", 0.18)),
        Part::new("to", to, Enter::with("fade-up", "to-box", 0.1)),
        Part::new("", line, link.enter("to-box", 0.05, Kind::Large)),
        Part::new(
            "tip",
            tip,
            Enter::after("fade", "", -0.08).kind(Kind::Small),
        ),
    ];
    parts.extend(label.map(|layer| Part::new("label", layer, Enter::after("fade-up", "", -0.2))));
    Ok(Built {
        parts,
        promises: vec![
            Promise::visible_by(""),
            Promise::Before {
                part: "from".into(),
                other: "to".into(),
            },
        ],
        ..Built::default()
    })
}

/// The thin line under a chart.
fn axis_line(ctx: &Context, name: &str, rest: RectBox, y: f64) -> Object {
    let color = with_alpha(ctx.style.paint("text"), 0.35);
    let room = RectBox::new(rest.x, y, rest.width, ctx.px(3.0).max(2.0));
    shape_layer(ctx, ShapeSpec::new(name, room, &color))
}

pub static BAR_CHART_GROW: Definition = Definition {
    name: "bar-chart-grow",
    group: "explainer",
    about: "bars grow from a baseline to the values given while each value counts up above its bar",
    copy: &[
        CopyField {
            key: "bars",
            kind: CopyKind::Texts {
                least: 2,
                most: 6,
                length: 16,
                of: "bars",
            },
            required: true,
            about: "2 to 6 bars, each {label, value}",
        },
        CopyField::text("title", 48, "a title above the chart"),
        CopyField::text("suffix", 6, "written after each value, such as % or k"),
    ],
    media: MediaUse::None,
    slots: FULL,
    still: false,
    build: bar_chart_grow,
};

fn bar_chart_grow(ctx: &mut Context, given: &Given) -> Result<Built, BlocksError> {
    let mut bars = Vec::new();
    for (index, bar) in given.list("bars").iter().enumerate() {
        let label = bar.get("label").and_then(Value::as_str);
        let value = bar.get("value").and_then(Value::as_f64);
        match (label, value) {
            (Some(label), Some(value)) if value >= 0.0 => bars.push((label.trim(), value)),
            _ => {
                return Err(ctx.error(format!(
                    "bar-chart-grow copy.bars[{index}] must be {{label, value}} with a value of 0 or more."
                )));
            }
        }
    }
    let values: Vec<f64> = bars.iter().map(|(_, value)| *value).collect();
    let suffix = given.text("suffix").unwrap_or_default();
    let heading = titled(ctx, given, 0.2)?;
    let rest = heading.rest;
    let columns = split_columns(rest, &vec![1.0; bars.len()], ctx.px(28.0));
    let places = values.iter().map(|value| decimals_of(*value)).max();
    let places = places.unwrap_or(0);
    let mut words = Vec::with_capacity(bars.len());
    let (mut name_height, mut value_height) = (0f64, 0f64);
    for ((label, value), room) in bars.iter().zip(&columns) {
        let name = text_layer(
            ctx,
            TextSpec {
                align: "center",
                max_lines: 2,
                ..TextSpec::new(
                    "name",
                    label,
                    "caption",
                    "label",
                    tall(*room, rest.height * 0.2),
                )
            },
        )?;
        let written = format!("{}{suffix}", format_number(*value, places));
        let room = tall(*room, rest.height * 0.15);
        let value = text_layer(
            ctx,
            TextSpec {
                align: "center",
                max_lines: 1,
                weight: Some(700.0),
                ..TextSpec::new("value", &written, "caption", "label", room)
            },
        )?;
        name_height = name_height.max(name.number("height"));
        value_height = value_height.max(value.number("height"));
        words.push((name, value));
    }
    let above = ctx.px(14.0);
    let baseline = rest.y + rest.height - name_height - ctx.px(18.0);
    let room = baseline - rest.y - value_height - above;
    let top = values.iter().fold(0.0, |most: f64, value| most.max(*value));
    let top = if top > 0.0 { top } else { 1.0 };
    let axis = axis_line(ctx, "Baseline", rest, baseline);
    let (mut parts, opening) = heading.open("grow-x", -0.2);
    parts.push(Part::new("axis", axis, opening.kind(Kind::Medium)));
    let mut extras = Vec::new();
    let easing = ctx.move_easing();
    let step = step_for(&values);
    for (index, ((mut name, mut label), (text, value))) in words.into_iter().zip(&bars).enumerate()
    {
        let share = value / top;
        let column = columns[index];
        let width = (column.width * 0.72).min(ctx.px(170.0));
        let height = whole(share * room).max(ctx.px(6.0));
        let area = RectBox::new(
            column.x + (column.width - width) / 2.0,
            baseline - height,
            width,
            height,
        );
        let color = if *value == top { "accent2" } else { "accent" };
        let shape = shape_layer(
            ctx,
            ShapeSpec::new(&format!("Bar {text}"), area, color)
                .radius(ctx.px(10.0).min(width / 4.0)),
        );
        name.put("y", baseline + ctx.px(18.0));
        let tall = label.number("height");
        let y = whole(shape.number("y") - above - tall);
        label.put("y", y);
        let part = nth("bar", index);
        let at = index as f64;
        let number = format!("value-{}", index + 1);
        parts.push(Part::new(
            format!("name-{}", index + 1),
            name,
            Enter::with("fade", "axis", 0.1 + at * 0.05),
        ));
        parts.push(Part::new(
            part.as_str(),
            shape,
            Enter::with("grow-y", "axis", 0.2 + at * 0.1)
                .anchor("bottom")
                .kind(Kind::Headline)
                .nudge(share * 0.4 - 0.2),
        ));
        parts.push(Part::new(
            number.as_str(),
            label,
            Enter::with("fade", &part, 0.05).kind(Kind::Text),
        ));
        // The value rides up with the top of its bar, counting as it goes.
        let ride = animation(
            "Ride up",
            "custom",
            0.0,
            0.0,
            easing.clone(),
            json!({"y": baseline - above - tall}),
            json!({"y": y}),
        );
        extras.push(Extra::riding(&number, "ride", &part, ride));
        if *value > 0.0 {
            let count = counter(0.0, easing.clone(), 0.0, *value, step);
            extras.push(Extra::riding(&number, "count", &part, count));
        }
    }
    Ok(Built {
        parts,
        extras,
        promises: vec![Promise::visible_by(""), Promise::inside_frame("name-1")],
        ..Built::default()
    })
}

pub static LINE_CHART_DRAW: Definition = Definition {
    name: "line-chart-draw",
    group: "explainer",
    about: "a line draws through the values given from left to right, then a dot and the last value appear at its end",
    copy: &[
        CopyField {
            key: "points",
            kind: CopyKind::Numbers { least: 3, most: 12 },
            required: true,
            about: "3 to 12 values, in order",
        },
        CopyField::text("title", 48, "a title above the chart"),
        CopyField::texts(
            "labels",
            2,
            12,
            8,
            "labels under the line, one per value, such as months",
        ),
        CopyField::text("suffix", 6, "written after the last value, such as % or k"),
    ],
    media: MediaUse::None,
    slots: FULL,
    still: false,
    build: line_chart_draw,
};

fn line_chart_draw(ctx: &mut Context, given: &Given) -> Result<Built, BlocksError> {
    let points: Vec<f64> = given
        .list("points")
        .iter()
        .filter_map(Value::as_f64)
        .collect();
    let labels = given.texts("labels");
    let count = points.len();
    if !labels.is_empty() && labels.len() != count {
        return Err(ctx.error(format!(
            "line-chart-draw copy.labels needs one label per value ({count})."
        )));
    }
    let heading = titled(ctx, given, 0.2)?;
    let rest = heading.rest;
    let places = points.iter().map(|value| decimals_of(*value)).max();
    let written = format!(
        "{}{}",
        format_number(points[count - 1], places.unwrap_or(0)),
        given.text("suffix").unwrap_or_default()
    );
    let room = RectBox {
        width: (rest.width * 0.4).min(ctx.px(360.0)),
        height: rest.height * 0.2,
        ..rest
    };
    let mut value = text_layer(
        ctx,
        TextSpec {
            align: "right",
            max_lines: 1,
            weight: Some(700.0),
            ..TextSpec::new("value", &written, "caption", "h2", room)
        },
    )?;
    // Labels under the axis: every one when there are 6 or fewer, else first, middle and last.
    let shown: Vec<usize> = if labels.is_empty() {
        Vec::new()
    } else if count <= 6 {
        (0..count).collect()
    } else {
        vec![0, (count - 1) / 2, count - 1]
    };
    let label_width = ctx.px(180.0).min(rest.width / shown.len().max(1) as f64);
    let label = |text: &str, y: f64, height: f64, x: f64| {
        let spec = TextSpec {
            align: "center",
            max_lines: 1,
            ..TextSpec::new(
                "labels",
                text,
                "caption",
                "label",
                RectBox::new(x, y, label_width, height),
            )
        };
        text_layer(ctx, spec)
    };
    let label_height = match labels.first() {
        Some(text) => label(text, rest.y, rest.height * 0.15, rest.x)?.number("height"),
        None => 0.0,
    };
    let label_room = if shown.is_empty() {
        0.0
    } else {
        label_height + ctx.px(20.0)
    };
    let above = value.number("height") + ctx.px(36.0);
    let plot = RectBox::new(
        rest.x + ctx.px(12.0),
        rest.y + above,
        rest.width - ctx.px(24.0),
        rest.height - above - label_room - ctx.px(14.0),
    );
    let low = points.iter().copied().fold(f64::INFINITY, f64::min);
    let high = points.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let spots: Vec<(f64, f64)> = points
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let x = index as f64 / (count - 1) as f64 * plot.width;
            let y = if high == low {
                plot.height / 2.0
            } else {
                plot.height - (value - low) / (high - low) * plot.height
            };
            (whole(x), whole(y))
        })
        .collect();
    let path: Vec<String> = spots
        .iter()
        .enumerate()
        .map(|(index, (x, y))| format!("{}{x} {y}", if index == 0 { "M" } else { "L" }))
        .collect();
    let line = create_layer(
        LayerType::Path,
        json!({
            "name": "Line", "path": path.join(" "), "role": "decor",
            "x": plot.x, "y": plot.y, "width": plot.width, "height": plot.height,
            "fillEnabled": false, "stroke": ctx.style.paint("accent"),
            "strokeWidth": ctx.px(8.0).max(3.0), "strokeAlign": "center",
        }),
    );
    let axis = axis_line(ctx, "Axis", rest, plot.y + plot.height + ctx.px(14.0));
    let size = ctx.px(30.0);
    let (end_x, end_y) = spots[count - 1];
    let room = RectBox::new(
        plot.x + end_x - size / 2.0,
        plot.y + end_y - size / 2.0,
        size,
        size,
    );
    let dot = shape_layer(ctx, ShapeSpec::ellipse("End dot", room, "accent2"));
    let (width, height) = (value.number("width"), value.number("height"));
    let x = (rest.x + rest.width - width).min(plot.x + end_x - width + size / 2.0);
    value.put("x", whole(x));
    value.put(
        "y",
        whole(plot.y + end_y - size / 2.0 - ctx.px(16.0) - height),
    );
    let label_y = axis.number("y") + ctx.px(20.0);
    let mut marks = Vec::with_capacity(shown.len());
    for point in shown {
        let mut mark = label(labels[point], label_y, label_height * 2.0, 0.0)?;
        let x = (plot.x + spots[point].0 - label_width / 2.0)
            .max(rest.x)
            .min(rest.x + rest.width - label_width);
        mark.put("x", whole(x));
        marks.push(mark);
    }
    let (mut parts, opening) = heading.open("grow-x", -0.2);
    parts.push(Part::new("axis", axis, opening.kind(Kind::Medium)));
    for (order, mark) in marks.into_iter().enumerate() {
        parts.push(Part::new(
            format!("label-{}", order + 1),
            mark,
            Enter::with("fade", "axis", 0.1 + order as f64 * 0.04),
        ));
    }
    parts.extend([
        Part::new(
            "",
            line,
            Enter::with("wipe", "axis", 0.25).kind(Kind::Large),
        ),
        Part::new("dot", dot, Enter::after("pop", "", -0.05).kind(Kind::Small)),
        Part::new("value", value, Enter::after("fade-up", "dot", -0.1)),
    ]);
    Ok(Built {
        parts,
        promises: vec![Promise::visible_by("value"), Promise::inside_frame("value")],
        ..Built::default()
    })
}

pub static NUMBER_COUNTER: Definition = Definition {
    name: "number-counter",
    group: "explainer",
    about: "a large number counts up to the value given, with a label under it",
    copy: &[
        CopyField::number("value", "the number it counts to").required(),
        CopyField::text("label", 48, "what the number is"),
        CopyField::text("prefix", 4, "written before the number, such as $"),
        CopyField::text("suffix", 6, "written after the number, such as % or +"),
        CopyField::number("from", "the number it counts from (0 when left out)"),
    ],
    media: MediaUse::None,
    slots: Slots {
        landscape: "A2:F5",
        portrait: "A1:F4",
        square: "A2:F5",
    },
    still: false,
    build: number_counter,
};

fn number_counter(ctx: &mut Context, given: &Given) -> Result<Built, BlocksError> {
    let align = align_of(ctx, given.settings, &["center", "left"])?;
    let value = given.number("value").unwrap_or(0.0);
    let written = format!(
        "{}{}{}",
        given.text("prefix").unwrap_or_default(),
        format_number(value, decimals_of(value)),
        given.text("suffix").unwrap_or_default()
    );
    let mut number = text_layer(
        ctx,
        TextSpec {
            size: Some(whole(ctx.style.size("display") * 1.3)),
            align,
            color: "accent",
            max_lines: 1,
            ..TextSpec::new("number", &written, "headline", "display", given.top(0.55))
        },
    )?;
    let mut label = given
        .text("label")
        .map(|text| {
            let spec = TextSpec {
                align,
                max_lines: 2,
                ..TextSpec::new("label", text, "subhead", "body", given.top(0.3))
            };
            text_layer(ctx, spec)
        })
        .transpose()?;
    let mut rows = vec![Row {
        layer: &mut number,
        gap: 0.0,
    }];
    rows.extend(label.as_mut().map(|layer| Row {
        layer,
        gap: ctx.px(24.0),
    }));
    column(given.area, rows);
    let style = style_of(ctx, given.settings, &["fade-up", "scale"], &[])?;
    let mut parts = vec![Part::new(
        "",
        number,
        Enter::at(style, 0.0).kind(Kind::Headline),
    )];
    parts.extend(label.map(|layer| Part::new("label", layer, Enter::after("fade-up", "", -0.2))));
    let from = given.number("from").unwrap_or(0.0);
    let mut extras = Vec::new();
    if from != value {
        let length = duration_of("hero", ctx.style.feel.position);
        let easing = json!(easing_of("hero", 0.5));
        let count = counter(length, easing, from, value, step_for(&[value, from]));
        extras.push(Extra::with("", "count", "", count));
    }
    Ok(Built {
        parts,
        extras,
        promises: Promise::usual(),
        ..Built::default()
    })
}
