//! Vertical video recipes: hook-slam, caption-pop, tip-card, progress-bar, follow-cta. They are
//! laid out for 9:16 first (inside the area phone apps leave clear) and also work in 16:9 and 1:1.
use super::common::{
    PillSpec, RETIRED_KICKER, align_of, card_around, counter, decimals_of, format_number, inset,
    logo_picture, pill_with_text, shift_x, style_of, tall,
};
use crate::BlocksError;
use crate::formats::RectBox;
use crate::scene::build::{
    Context, Kind, Row, ShapeSpec, TextSpec, align_in, column, shape_layer, text_layer, text_width,
};
use crate::scene::runner::{
    Built, CopyField, Definition, Enter, Extra, Given, MediaUse, Part, Promise, Slots,
};
use crate::scene::values::{Fields, whole};
use serde_json::{Value, json};

pub static HOOK_SLAM: Definition = Definition {
    name: "hook-slam",
    group: "vertical",
    about: "a short, very large hook slams in over the first second, underlined in the accent color",
    copy: &[
        CopyField::text("text", 40, "the hook, a few words").required(),
        RETIRED_KICKER,
    ],
    media: MediaUse::None,
    slots: Slots {
        landscape: "A2:F5",
        portrait: "A1:F4",
        square: "A1:F5",
    },
    still: false,
    build: hook_slam,
};

fn hook_slam(ctx: &mut Context, given: &Given) -> Result<Built, BlocksError> {
    let align = align_of(ctx, given.settings, &["center", "left"])?;
    ctx.used.insert("uppercase");
    let asked = given.settings.get("uppercase").and_then(Value::as_bool);
    let uppercase = asked.unwrap_or_else(|| ctx.rng.roll() < 0.5);
    let text = given.text("text").unwrap_or_default();
    let mut hook = text_layer(
        ctx,
        TextSpec {
            size: Some(whole(ctx.style.size("display") * 1.1)),
            align,
            max_lines: 4,
            uppercase,
            ..TextSpec::new("hook", text, "headline", "display", given.top(0.78))
        },
    )?;
    let wide = whole(text_width(ctx, &hook)? * 0.4).max(ctx.px(120.0));
    let room = RectBox::new(
        0.0,
        0.0,
        hook.number("width").min(wide),
        ctx.px(12.0).max(6.0),
    );
    let mut bar = shape_layer(
        ctx,
        ShapeSpec::new("Underline", room, "accent").radius(ctx.px(6.0)),
    );
    let gap = ctx.px(30.0);
    column(
        given.area,
        vec![
            Row {
                layer: &mut hook,
                gap,
            },
            Row {
                layer: &mut bar,
                gap,
            },
        ],
    );
    align_in(&mut bar, given.area, align);
    let style = style_of(ctx, given.settings, &["slam", "slam", "rise"], &[])?;
    Ok(Built {
        parts: vec![
            Part::new("", hook, Enter::at(style, 0.0)),
            Part::new(
                "bar",
                bar,
                Enter::after("grow-x", "", -0.1)
                    .anchor(align)
                    .kind(Kind::Medium),
            ),
        ],
        promises: Promise::usual(),
        ..Built::default()
    })
}

pub static CAPTION_POP: Definition = Definition {
    name: "caption-pop",
    group: "vertical",
    about: "a spoken-style caption pops in word by word on a dark box low in the safe area",
    copy: &[CopyField::text("text", 90, "the caption").required()],
    media: MediaUse::None,
    slots: Slots {
        landscape: "B5:E6",
        portrait: "A4:F6",
        square: "A5:F6",
    },
    still: false,
    build: caption_pop,
};

fn caption_pop(ctx: &mut Context, given: &Given) -> Result<Built, BlocksError> {
    let area = given.area;
    let pad = ctx.px(26.0);
    let inner = inset(area, pad);
    let text = given.text("text").unwrap_or_default();
    let mut caption = text_layer(
        ctx,
        TextSpec {
            align: "center",
            max_lines: 3,
            weight: Some(700.0),
            ..TextSpec::new("caption", text, "caption", "h2", inner)
        },
    )?;
    let height = caption.number("height");
    let y = whole(inner.y + inner.height - height);
    caption.put("y", y);
    let used = caption
        .number("width")
        .min(text_width(ctx, &caption)? + 4.0);
    let room = RectBox::new(
        area.x + (area.width - used) / 2.0 - pad,
        y - pad * 0.7,
        used + 2.0 * pad,
        height + pad * 1.4,
    );
    let back = shape_layer(
        ctx,
        ShapeSpec {
            opacity: 0.92,
            ..ShapeSpec::new("Caption box", room, "surface").radius(ctx.px(18.0))
        },
    );
    Ok(Built {
        parts: vec![
            Part::new("box", back, Enter::at("fade", 0.0).kind(Kind::Medium)),
            Part::new("", caption, Enter::with("rise", "box", 0.05)),
        ],
        promises: Promise::usual(),
        ..Built::default()
    })
}

const CARD_SLOTS: Slots = Slots {
    landscape: "B2:E5",
    portrait: "A2:F5",
    square: "A2:F5",
};

pub static TIP_CARD: Definition = Definition {
    name: "tip-card",
    group: "vertical",
    about: "a card with a numbered chip (Tip 3) and the tip itself",
    copy: &[
        CopyField::text("title", 24, "the chip, such as Tip 3").required(),
        CopyField::text("text", 120, "the tip").required(),
    ],
    media: MediaUse::None,
    slots: CARD_SLOTS,
    still: false,
    build: tip_card,
};

fn tip_card(ctx: &mut Context, given: &Given) -> Result<Built, BlocksError> {
    let inner = inset(given.area, ctx.px(52.0));
    let align = align_of(ctx, given.settings, &["left"])?;
    let mut chip = pill_with_text(
        ctx,
        PillSpec {
            text: given.text("title").unwrap_or_default(),
            role: "caption",
            step: "label",
            area: tall(inner, inner.height * 0.2),
            pad_x: 28.0,
            pad_y: 12.0,
            uppercase: true,
        },
    )?;
    let text = given.text("text").unwrap_or_default();
    let mut tip = text_layer(
        ctx,
        TextSpec {
            align,
            max_lines: 6,
            ..TextSpec::new("tip", text, "body", "h2", tall(inner, inner.height * 0.72))
        },
    )?;
    let gap = ctx.px(32.0);
    let stack = column(
        inner,
        vec![
            Row {
                layer: &mut chip.shape,
                gap,
            },
            Row {
                layer: &mut tip,
                gap,
            },
        ],
    );
    chip.settle();
    // The card is as wide as its words (balanced lines are often narrower than the slot), and
    // sits in the middle of the slot.
    let width = tip.number("width").max(chip.shape.number("width"));
    let free = (inner.width - width) / 2.0;
    shift_x(&mut [&mut chip.shape, &mut chip.label, &mut tip], free);
    let card = card_around(
        ctx,
        RectBox::new(inner.x + free, stack.y, width, stack.height),
    );
    let style = style_of(
        ctx,
        given.settings,
        &["scale", "fade-up", "slide-left"],
        &[],
    )?;
    Ok(Built {
        parts: vec![
            Part::new("card", card, Enter::at(style, 0.0).kind(Kind::Large)),
            Part::new(
                "chip",
                chip.shape,
                Enter::with("scale", "card", 0.2).kind(Kind::Small),
            ),
            Part::new("label", chip.label, Enter::with("fade", "chip", 0.05)),
            Part::new("", tip, Enter::after("fade-up", "chip", -0.05)),
        ],
        promises: Promise::usual(),
        ..Built::default()
    })
}

pub static PROGRESS_BAR: Definition = Definition {
    name: "progress-bar",
    group: "vertical",
    about: "a labeled bar fills to a percentage while the number counts up",
    copy: &[
        CopyField::text("text", 40, "what the bar measures").required(),
        CopyField::number(
            "value",
            "the percentage it fills to, 1 to 100 (100 when left out)",
        ),
    ],
    media: MediaUse::None,
    slots: Slots {
        landscape: "B3:E4",
        portrait: "A3:F4",
        square: "A3:F4",
    },
    still: false,
    build: progress_bar,
};

fn progress_bar(ctx: &mut Context, given: &Given) -> Result<Built, BlocksError> {
    let area = given.area;
    let value = given.number("value").unwrap_or(100.0);
    if !(1.0..=100.0).contains(&value) {
        return Err(ctx.error("progress-bar: copy.value must be from 1 to 100."));
    }
    let written = format!("{}%", format_number(value, decimals_of(value)));
    let right = RectBox::new(
        area.x + area.width * 0.66,
        area.y,
        area.width * 0.34,
        area.height * 0.5,
    );
    let mut percent = text_layer(
        ctx,
        TextSpec {
            align: "right",
            color: "accent",
            max_lines: 1,
            weight: Some(700.0),
            ..TextSpec::new("percent", &written, "caption", "h2", right)
        },
    )?;
    let left = RectBox::new(area.x, area.y, area.width * 0.62, area.height * 0.5);
    let text = given.text("text").unwrap_or_default();
    let mut label = text_layer(
        ctx,
        TextSpec {
            max_lines: 2,
            ..TextSpec::new("label", text, "body", "body", left)
        },
    )?;
    let thick = ctx.px(26.0).max(10.0);
    let gap = ctx.px(28.0);
    let row = label.number("height").max(percent.number("height"));
    let top = whole(area.y + (area.height - row - gap - thick) / 2.0);
    label.put("y", top + row - label.number("height"));
    percent.put("y", top + row - percent.number("height"));
    let bar = |name, width, color| {
        let room = RectBox::new(area.x, top + row + gap, width, thick);
        let spec = ShapeSpec::new(name, room, color).radius(whole(thick / 2.0));
        shape_layer(ctx, spec)
    };
    let track = bar("Track", area.width, "surface");
    let filled = whole(area.width * value / 100.0).max(thick);
    let fill = bar("Fill", filled, "accent");
    let step = if value >= 10.0 { 1.0 } else { 0.1 };
    let count = counter(0.0, json!(null), 0.0, value, step);
    Ok(Built {
        parts: vec![
            Part::new("label", label, Enter::at("fade-up", 0.0)),
            Part::new(
                "track",
                track,
                Enter::with("fade", "label", 0.1).kind(Kind::Medium),
            ),
            Part::new(
                "fill",
                fill,
                Enter::after("grow-x", "track", -0.05).kind(Kind::Headline),
            ),
            Part::new(
                "",
                percent,
                Enter::with("fade", "fill", 0.0).kind(Kind::Text),
            ),
        ],
        extras: vec![Extra::riding("", "count", "fill", count)],
        promises: vec![Promise::visible_by(""), Promise::inside_frame("label")],
        ..Built::default()
    })
}

pub static FOLLOW_CTA: Definition = Definition {
    name: "follow-cta",
    group: "vertical",
    about: "the logo, a follow line and the handle in an accent pill; it stays to the end",
    copy: &[
        CopyField::text("text", 32, "the line, such as Follow for daily tips").required(),
        CopyField::text("handle", 32, "the account, such as @kino").required(),
    ],
    media: MediaUse::Optional,
    slots: CARD_SLOTS,
    still: false,
    build: follow_cta,
};

fn follow_cta(ctx: &mut Context, given: &Given) -> Result<Built, BlocksError> {
    let area = given.area;
    let own = ctx.logo.as_ref().and_then(|logo| logo.media.clone());
    let picture = given.media.first().cloned().or(own);
    let mut mark = picture.map(|picture| {
        let mut mark = logo_picture(&picture, given.top(0.26));
        align_in(&mut mark, area, "center");
        mark
    });
    let text = given.text("text").unwrap_or_default();
    let mut line = text_layer(
        ctx,
        TextSpec {
            align: "center",
            max_lines: 3,
            ..TextSpec::new("text", text, "cta", "h1", given.top(0.4))
        },
    )?;
    let mut pill = pill_with_text(
        ctx,
        PillSpec {
            text: given.text("handle").unwrap_or_default(),
            role: "cta",
            step: "body",
            area: given.top(0.2),
            pad_x: 40.0,
            pad_y: 18.0,
            uppercase: false,
        },
    )?;
    let gap = ctx.px(40.0);
    let mut rows: Vec<Row> = mark
        .as_mut()
        .map(|layer| Row { layer, gap })
        .into_iter()
        .collect();
    rows.push(Row {
        layer: &mut line,
        gap,
    });
    rows.push(Row {
        layer: &mut pill.shape,
        gap,
    });
    column(area, rows);
    pill.center_in(area);
    pill.settle();
    let enter = if mark.is_some() {
        Enter::after("rise", "logo", -0.2)
    } else {
        Enter::at("rise", 0.0)
    };
    let mut parts: Vec<Part> = mark
        .map(|mark| Part::new("logo", mark, Enter::at("pop", 0.0).kind(Kind::Logo)))
        .into_iter()
        .collect();
    parts.extend([
        Part::new("", line, enter),
        Part::new(
            "button",
            pill.shape,
            Enter::after("scale", "", -0.1).kind(Kind::Medium),
        ),
        Part::new("handle", pill.label, Enter::with("fade", "button", 0.06)),
    ]);
    Ok(Built {
        parts,
        promises: Promise::usual(),
        ..Built::default()
    })
}
