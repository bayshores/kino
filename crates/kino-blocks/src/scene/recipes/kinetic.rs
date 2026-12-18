//! Logo and kinetic type recipes: logo-build, wordmark-type, word-stack, split-reveal, title-type.
use super::common::{RETIRED_KICKER, align_of, headline_step, style_of, tall};
use crate::BlocksError;
use crate::formats::RectBox;
use crate::scene::build::{
    Context, Kind, Row, ShapeSpec, TextSpec, align_in, column, image_layer, shape_layer,
    text_layer, text_width,
};
use crate::scene::runner::{
    Built, CopyField, Definition, Enter, Given, MediaUse, Part, Promise, Slots,
};
use crate::scene::values::{Fields, Object, whole};

pub static LOGO_BUILD: Definition = Definition {
    name: "logo-build",
    group: "kinetic",
    about: "an accent ring draws round, the logo pops into it, then an optional name rises under it",
    copy: &[CopyField::text(
        "text",
        24,
        "the brand's name under the logo",
    )],
    media: MediaUse::Optional,
    slots: Slots {
        landscape: "B1:E6",
        portrait: "A1:F5",
        square: "A1:F6",
    },
    still: false,
    build: logo_build,
};

fn logo_build(ctx: &mut Context, given: &Given) -> Result<Built, BlocksError> {
    let area = given.area;
    let own = ctx.logo.as_ref().and_then(|logo| logo.media.clone());
    let Some(picture) = given.media.first().cloned().or(own) else {
        return Err(ctx.error("logo-build needs a logo picture (media, or a brand with a logo picture). For a text logo use wordmark-type."));
    };
    let name = given.text("text");
    let share = if name.is_some() { 0.6 } else { 0.8 };
    let size = whole((area.width * 0.8).min(area.height * share));
    let mut ring = shape_layer(
        ctx,
        ShapeSpec::ellipse("Ring", RectBox::new(0.0, 0.0, size, size), "accent")
            .stroke("accent", ctx.px(8.0).max(3.0)),
    );
    ring.put("fillEnabled", false);
    let mut name = name
        .map(|name| {
            let spec = TextSpec {
                align: "center",
                max_lines: 1,
                ..TextSpec::new("name", name, "logo", "h1", given.top(0.25))
            };
            text_layer(ctx, spec)
        })
        .transpose()?;
    let mut rows = vec![Row {
        layer: &mut ring,
        gap: 0.0,
    }];
    rows.extend(name.as_mut().map(|layer| Row {
        layer,
        gap: ctx.px(40.0),
    }));
    column(area, rows);
    align_in(&mut ring, area, "center");
    let inside = whole(size * 0.56);
    let edge = (size - inside) / 2.0;
    let room = RectBox::new(
        ring.number("x") + edge,
        ring.number("y") + edge,
        inside,
        inside,
    );
    let logo = image_layer(&picture, room, Some("logo"), Some("Logo"));
    let mut parts = vec![
        Part::new("ring", ring, Enter::at("draw", 0.0).kind(Kind::Headline)),
        Part::new(
            "",
            logo,
            Enter::after("pop", "ring", -0.25).kind(Kind::Logo),
        ),
    ];
    parts.extend(name.map(|layer| Part::new("name", layer, Enter::after("rise", "", -0.1))));
    Ok(Built {
        parts,
        promises: Promise::usual(),
        ..Built::default()
    })
}

const TITLE_SLOTS: Slots = Slots {
    landscape: "A2:F5",
    portrait: "A1:F5",
    square: "A1:F6",
};

pub static WORDMARK_TYPE: Definition = Definition {
    name: "wordmark-type",
    group: "kinetic",
    about: "a wordmark types on letter by letter, then an accent cursor appears after it",
    copy: &[CopyField::text("text", 24, "the wordmark").required()],
    media: MediaUse::None,
    slots: Slots {
        landscape: "A2:F5",
        portrait: "A2:F5",
        square: "A2:F5",
    },
    still: false,
    build: wordmark_type,
};

fn wordmark_type(ctx: &mut Context, given: &Given) -> Result<Built, BlocksError> {
    let area = given.area;
    let narrow = RectBox {
        x: area.x + area.width * 0.05,
        width: area.width * 0.9,
        ..area
    };
    let text = given.text("text").unwrap_or_default();
    let word = text_layer(
        ctx,
        TextSpec {
            align: "center",
            valign: "middle",
            max_lines: 1,
            ..TextSpec::new("word", text, "logo", "display", narrow)
        },
    )?;
    let used = text_width(ctx, &word)?;
    let height = whole(word.number("fontSize") * 0.86);
    let room = RectBox::new(
        word.number("x") + (word.number("width") + used) / 2.0 + ctx.px(12.0),
        word.number("y") + (word.number("height") - height) / 2.0,
        ctx.px(12.0).max(4.0),
        height,
    );
    let cursor = shape_layer(ctx, ShapeSpec::new("Cursor", room, "accent"));
    Ok(Built {
        parts: vec![
            Part::new("", word, Enter::at("type", 0.0)),
            Part::new(
                "cursor",
                cursor,
                Enter::after("fade", "", -0.05).kind(Kind::Small),
            ),
        ],
        promises: Promise::usual(),
        ..Built::default()
    })
}

pub static WORD_STACK: Definition = Definition {
    name: "word-stack",
    group: "kinetic",
    about: "2 to 5 words stack up one line each, sliding in from alternate sides; the last is in the accent color",
    copy: &[CopyField::texts("words", 2, 5, 16, "the words, one per line").required()],
    media: MediaUse::None,
    slots: Slots {
        landscape: "A1:F6",
        portrait: "A1:F5",
        square: "A1:F6",
    },
    still: false,
    build: word_stack,
};

fn word_stack(ctx: &mut Context, given: &Given) -> Result<Built, BlocksError> {
    let area = given.area;
    let align = align_of(ctx, given.settings, &["left", "center"])?;
    let words = given.texts("words");
    let count = words.len();
    let gap = ctx.px(8.0);
    let share = tall(
        area,
        (area.height - gap * (count - 1) as f64) / count as f64,
    );
    let line = |word: &str, size: f64, color: &str| {
        let spec = TextSpec {
            size: Some(size),
            align,
            color,
            max_lines: 1,
            uppercase: true,
            ..TextSpec::new("word", word, "headline", "display", share)
        };
        text_layer(ctx, spec)
    };
    // Every word uses the size of the one that needs the smallest.
    let mut size = whole(ctx.style.size("display") * 1.2);
    let largest = size;
    for word in &words {
        size = size.min(line(word, largest, "text")?.number("fontSize"));
    }
    let mut layers = Vec::with_capacity(count);
    for (index, word) in words.iter().enumerate() {
        let color = if index == count - 1 { "accent" } else { "text" };
        layers.push(line(word, size, color)?);
    }
    column(
        area,
        layers.iter_mut().map(|layer| Row { layer, gap }).collect(),
    );
    let sides = if ctx.rng.roll() < 0.5 {
        ["slide-left", "slide-right"]
    } else {
        ["slide-right", "slide-left"]
    };
    let nudges = [0.0, 0.2, -0.1, 0.3, 0.1];
    let part = |index: usize| {
        if index == 0 {
            String::new()
        } else {
            format!("word-{}", index + 1)
        }
    };
    let last = part(count - 1);
    let parts = layers
        .into_iter()
        .enumerate()
        .map(|(index, layer)| {
            let side = sides[index % 2];
            let enter = if index == 0 {
                Enter::at(side, 0.0)
            } else {
                let style = if index == count - 1 { "slam" } else { side };
                Enter::after(style, &part(index - 1), -0.28).nudge(nudges[index])
            };
            Part::new(part(index), layer, enter.kind(Kind::Headline))
        })
        .collect();
    Ok(Built {
        parts,
        promises: vec![
            Promise::visible_by(last.as_str()),
            Promise::inside_frame(""),
            Promise::main_before(last),
        ],
        ..Built::default()
    })
}

/// A line under a headline, when the copy has one.
fn sub_line(
    ctx: &Context,
    given: &Given,
    share: f64,
    align: &str,
) -> Result<Option<Object>, BlocksError> {
    given
        .text("sub")
        .map(|text| {
            let spec = TextSpec {
                align,
                max_lines: 2,
                ..TextSpec::new("sub", text, "subhead", "body", given.top(share))
            };
            text_layer(ctx, spec)
        })
        .transpose()
}

pub static SPLIT_REVEAL: Definition = Definition {
    name: "split-reveal",
    group: "kinetic",
    about: "an accent line draws out from the middle; the headline rises above it and an optional line drops below it",
    copy: &[
        CopyField::text("text", 32, "the headline above the line").required(),
        CopyField::text("sub", 48, "a line under it"),
    ],
    media: MediaUse::None,
    slots: TITLE_SLOTS,
    still: false,
    build: split_reveal,
};

fn split_reveal(ctx: &mut Context, given: &Given) -> Result<Built, BlocksError> {
    let area = given.area;
    let text = given.text("text").unwrap_or_default();
    let share = if given.text("sub").is_some() {
        0.55
    } else {
        0.7
    };
    let mut head = text_layer(
        ctx,
        TextSpec {
            align: "center",
            max_lines: 2,
            ..TextSpec::new(
                "headline",
                text,
                "headline",
                headline_step(text),
                given.top(share),
            )
        },
    )?;
    let mut sub = sub_line(ctx, given, 0.25, "center")?;
    let room = RectBox::new(0.0, 0.0, whole(area.width * 0.86), ctx.px(6.0).max(4.0));
    let mut line = shape_layer(
        ctx,
        ShapeSpec::new("Split line", room, "accent").radius(ctx.px(3.0)),
    );
    let gap = ctx.px(30.0);
    let mut rows = vec![
        Row {
            layer: &mut head,
            gap,
        },
        Row {
            layer: &mut line,
            gap,
        },
    ];
    rows.extend(sub.as_mut().map(|layer| Row { layer, gap }));
    column(area, rows);
    align_in(&mut line, area, "center");
    let style = style_of(ctx, given.settings, &["fade-up", "rise"], &[])?;
    let mut parts = vec![
        Part::new(
            "line",
            line,
            Enter::at("grow-x", 0.0).anchor("center").kind(Kind::Medium),
        ),
        Part::new("", head, Enter::with(style, "line", 0.18)),
    ];
    parts.extend(sub.map(|layer| Part::new("sub", layer, Enter::with("fade-down", "", 0.12))));
    Ok(Built {
        parts,
        promises: Promise::usual(),
        ..Built::default()
    })
}

pub static TITLE_TYPE: Definition = Definition {
    name: "title-type",
    group: "kinetic",
    about: "a big centered tight uppercase title typing on by letter or word, a detail line below",
    copy: &[
        CopyField::text("text", 32, "the title").required(),
        RETIRED_KICKER,
        CopyField::text("sub", 60, "a detail line under the title"),
    ],
    media: MediaUse::None,
    slots: TITLE_SLOTS,
    still: false,
    build: title_type,
};

fn title_type(ctx: &mut Context, given: &Given) -> Result<Built, BlocksError> {
    let text = given.text("text").unwrap_or_default();
    let share = if given.text("sub").is_some() {
        0.55
    } else {
        0.7
    };
    let mut head = text_layer(
        ctx,
        TextSpec {
            size: Some(whole(ctx.style.size("display") * 1.15)),
            align: "center",
            max_lines: 2,
            uppercase: true,
            line_height: Some(0.95),
            ..TextSpec::new("headline", text, "headline", "display", given.top(share))
        },
    )?;
    // Tight tracking reads as condensed type in any family.
    head.put("letterSpacing", -2.0);
    let mut sub = sub_line(ctx, given, 0.22, "center")?;
    let mut rows = vec![Row {
        layer: &mut head,
        gap: 0.0,
    }];
    rows.extend(sub.as_mut().map(|layer| Row {
        layer,
        gap: ctx.px(28.0),
    }));
    column(given.area, rows);
    let style = style_of(ctx, given.settings, &["type", "rise"], &[])?;
    let mut parts = vec![Part::new("", head, Enter::at(style, 0.0))];
    let mut promises = Promise::usual();
    if let Some(sub) = sub {
        parts.push(Part::new("sub", sub, Enter::after("fade-up", "", 0.05)));
        promises.push(Promise::main_before("sub"));
    }
    Ok(Built {
        parts,
        promises,
        ..Built::default()
    })
}
