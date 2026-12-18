//! Promo recipes: logo-sting, headline-reveal, device-slide, feature-callout, screen-detail,
//! callout, price-pop, cta-end. Each returns its layers in drawing order (first is lowest) with
//! when each enters; the runner names them, times them and adds the exits.
use super::common::{
    PillSpec, RETIRED_KICKER, align_of, bounds_of, card_around, headline_step, inset, logo_picture,
    pill_with_text, style_of, tall, wordmark,
};
use crate::BlocksError;
use crate::formats::{RectBox, readable_clip_width, safe_area, slot_box};
use crate::scene::build::{
    Context, Kind, Media, Row, ShapeSpec, TextSpec, align_in, animation, column, column_at,
    image_layer, shape_layer, text_layer, text_width, with_alpha,
};
use crate::scene::runner::{
    Built, CopyField, Definition, Enter, Extra, Given, Leave, MediaUse, Part, Promise, Room,
    Screen, Slots, four_numbers, slot_area,
};
use crate::scene::style::Frame;
use crate::scene::values::{Fields, Object, create_layer, round_to, whole};
use kino_schema::LayerType;
use serde_json::{Value, json};

/// Where a screenshot pushes when nothing says better: its middle.
const MIDDLE: [f64; 4] = [30.0, 30.0, 40.0, 40.0];
/// The most output pixels a file pixel before a hold's push takes it past what stays sharp.
const SHARP_MOST: f64 = 1.1;

const BELOW: Slots = Slots {
    landscape: "B2:E5",
    portrait: "A2:F5",
    square: "A2:F5",
};
const ANYWHERE: Slots = Slots {
    landscape: "full",
    portrait: "full",
    square: "full",
};

pub static LOGO_STING: Definition = Definition {
    name: "logo-sting",
    group: "promo",
    about: "the logo lands in the middle, an accent rule draws under it, then an optional tagline",
    copy: &[
        CopyField::text("text", 24, "a wordmark, used when there is no logo picture"),
        CopyField::text("tagline", 48, "a short line under the logo"),
    ],
    media: MediaUse::Optional,
    slots: BELOW,
    still: false,
    build: logo_sting,
};

fn logo_sting(ctx: &mut Context, given: &Given) -> Result<Built, BlocksError> {
    let area = given.area;
    let logo = ctx.logo.clone().unwrap_or_default();
    let picture = given.media.first().cloned().or(logo.media);
    let word = given.text("text").map(str::to_string).or(logo.text);
    let share = if given.text("tagline").is_some() {
        0.42
    } else {
        0.55
    };
    let mut mark = if let Some(picture) = &picture {
        let room = RectBox {
            width: area.width * 0.62,
            ..given.top(share)
        };
        logo_picture(picture, room)
    } else if let Some(word) = &word {
        wordmark(ctx, word, given.top(share))?
    } else {
        return Err(ctx.error("logo-sting needs a logo: media (an uploaded picture), copy.text (a wordmark), or a brand with a logo."));
    };
    align_in(&mut mark, area, "center");
    let drawn = if picture.is_some() {
        mark.number("width")
    } else {
        text_width(ctx, &mark)?
    };
    let room = RectBox::new(
        0.0,
        0.0,
        whole(drawn * 0.32).max(ctx.px(96.0)),
        ctx.px(6.0).max(4.0),
    );
    let mut rule = shape_layer(
        ctx,
        ShapeSpec::new("Accent rule", room, "accent").radius(ctx.px(3.0)),
    );
    align_in(&mut rule, area, "center");
    let mut tagline = given
        .text("tagline")
        .map(|text| {
            let spec = TextSpec {
                align: "center",
                max_lines: 2,
                ..TextSpec::new("tagline", text, "subhead", "body", given.top(0.3))
            };
            text_layer(ctx, spec)
        })
        .transpose()?;
    let mut rows = vec![
        Row {
            layer: &mut mark,
            gap: 0.0,
        },
        Row {
            layer: &mut rule,
            gap: ctx.px(40.0),
        },
    ];
    rows.extend(tagline.as_mut().map(|layer| Row {
        layer,
        gap: ctx.px(30.0),
    }));
    column(area, rows);
    let choices = if picture.is_some() {
        ["scale", "pop", "fade-up"]
    } else {
        ["letters", "rise", "slam"]
    };
    let style = style_of(ctx, given.settings, &choices, &[])?;
    let kind = if style == "letters" {
        Kind::Letters
    } else {
        Kind::Logo
    };
    let mut parts = vec![
        Part::new("", mark, Enter::at(style, 0.0).kind(kind)),
        Part::new(
            "rule",
            rule,
            Enter::after("grow-x", "", -0.12)
                .anchor("center")
                .kind(Kind::Medium),
        ),
    ];
    let mut promises = Promise::usual();
    if let Some(tagline) = tagline {
        let enter = Enter::after("fade-up", "rule", -0.1);
        parts.push(Part::new("tagline", tagline, enter));
        promises.push(Promise::main_before("tagline"));
    }
    Ok(Built {
        parts,
        promises,
        ..Built::default()
    })
}

pub static HEADLINE_REVEAL: Definition = Definition {
    name: "headline-reveal",
    group: "promo",
    about: "a headline enters word by word or line by line, with an optional line under it",
    copy: &[
        CopyField::text("text", 70, "the headline").required(),
        CopyField::text("sub", 110, "a supporting line under the headline"),
        RETIRED_KICKER,
    ],
    media: MediaUse::None,
    slots: Slots {
        landscape: "A2:F5",
        portrait: "A1:F4",
        square: "A2:F5",
    },
    still: false,
    build: headline_reveal,
};

fn headline_reveal(ctx: &mut Context, given: &Given) -> Result<Built, BlocksError> {
    let align = align_of(ctx, given.settings, &["left", "center"])?;
    let text = given.text("text").unwrap_or_default();
    let share = if given.text("sub").is_some() {
        0.6
    } else {
        0.82
    };
    let line = |part, text, role, step, share| {
        let spec = TextSpec {
            align,
            max_lines: 3,
            ..TextSpec::new(part, text, role, step, given.top(share))
        };
        text_layer(ctx, spec)
    };
    let mut head = line("headline", text, "headline", headline_step(text), share)?;
    let mut sub = given
        .text("sub")
        .map(|text| line("sub", text, "subhead", "body", 0.28))
        .transpose()?;
    let mut rows = vec![Row {
        layer: &mut head,
        gap: 0.0,
    }];
    rows.extend(sub.as_mut().map(|layer| Row {
        layer,
        gap: ctx.px(30.0),
    }));
    column(given.area, rows);
    let style = style_of(
        ctx,
        given.settings,
        &["rise", "lines", "fade-up", "slam"],
        &["fade", "letters", "scale"],
    )?;
    let mut parts = vec![Part::new("", head, Enter::at(style, 0.0))];
    let mut promises = Promise::usual();
    if let Some(sub) = sub {
        parts.push(Part::new("sub", sub, Enter::after("fade-up", "", -0.2)));
        promises.push(Promise::main_before("sub"));
    }
    Ok(Built {
        parts,
        promises,
        ..Built::default()
    })
}

/// A soft ellipse of accent light behind a picture, gone before its edge.
fn stage_light(ctx: &Context, picture: RectBox) -> Object {
    let width = whole(picture.width * 1.5);
    let height = whole((picture.height * 1.6).max(width * 0.8));
    let accent = ctx.style.paint("accent");
    let room = RectBox::new(
        picture.x + picture.width / 2.0 - width / 2.0,
        picture.y + picture.height / 2.0 - height / 2.0,
        width,
        height,
    );
    let mut light = shape_layer(ctx, ShapeSpec::ellipse("Stage light", room, "accent"));
    light.put(
        "fill",
        json!({"type": "radial", "angle": 0.0, "stops": [
            {"offset": 0.0, "color": with_alpha(accent, 0.34)},
            {"offset": 0.45, "color": with_alpha(accent, 0.14)},
            {"offset": 0.76, "color": with_alpha(accent, 0.0)},
            {"offset": 1.0, "color": with_alpha(accent, 0.0)},
        ]}),
    );
    light
}

/// The region the settings give: [x, y, width, height] in percent of the picture.
fn asked_region(settings: &Object) -> Option<[f64; 4]> {
    settings.get("region").and_then(four_numbers)
}

/// A screenshot or screen recording (or any picture given a region) pushes slowly into its region
/// while it holds; region: false keeps it still.
fn screen_of(ctx: &mut Context, file: &Media, settings: &Object) -> Option<Screen> {
    ctx.used.insert("region");
    let off = settings.get("region") == Some(&Value::Bool(false));
    let moves = !off && (asked_region(settings).is_some() || file.screen);
    moves.then(|| Screen {
        busy: file.busy,
        ..Screen::default()
    })
}

/// The narrowest a screen recording may be drawn for its text to be read.
fn readable_width(file: &Media, frame: Frame) -> f64 {
    readable_clip_width(
        file.width,
        file.height,
        file.points,
        frame.width,
        frame.height,
    )
}

/// `value` from `low` to `high`; `low` wins when they cross.
fn between(value: f64, low: f64, high: f64) -> f64 {
    value.min(high).max(low)
}

fn rect_of(layer: &Object) -> RectBox {
    RectBox::new(
        layer.number("x"),
        layer.number("y"),
        layer.number("width"),
        layer.number("height"),
    )
}

/// A picture drawn at `scale` behind `window`, panned so the middle of `region` sits as near the
/// window's middle as covering it allows.
fn panned(size: (f64, f64), window: RectBox, scale: f64, region: [f64; 4]) -> RectBox {
    let (w, h) = (whole(size.0 * scale), whole(size.1 * scale));
    let mx = w * (region[0] + region[2] / 2.0) / 100.0;
    let my = h * (region[1] + region[3] / 2.0) / 100.0;
    let x = between(
        window.x + window.width / 2.0 - mx,
        window.x + window.width - w,
        window.x,
    );
    let y = between(
        window.y + window.height / 2.0 - my,
        window.y + window.height - h,
        window.y,
    );
    RectBox::new(whole(x), whole(y), w, h)
}

pub static DEVICE_SLIDE: Definition = Definition {
    name: "device-slide",
    group: "promo",
    about: "a product picture slides in large (the hero), with an optional headline beside or above it",
    copy: &[
        CopyField::text("text", 60, "a headline beside the picture"),
        CopyField::text("sub", 90, "a line under the headline"),
    ],
    media: MediaUse::Required,
    slots: ANYWHERE,
    still: false,
    build: device_slide,
};

/// Where the words and the picture of a device-slide go. A slot in the settings holds the picture.
fn device_boxes(
    ctx: &Context,
    given: &Given,
    wide: bool,
) -> Result<(Option<RectBox>, RectBox), BlocksError> {
    let frame = ctx.frame;
    let named = |slot: &str| slot_box(frame.width, frame.height, slot, 0.0);
    let has_text = given.text("text").is_some() || given.text("sub").is_some();
    let words = has_text
        .then(|| named(if wide { "A2:B5" } else { "A1:F2" }))
        .transpose()?;
    if let Some(slot) = given.settings.get("slot") {
        return Ok((words, slot_area(frame, slot)?));
    }
    let safe = safe_area(frame.width, frame.height);
    let file = &given.media[0];
    let picture = match words {
        // A wide picture alone in a tall frame runs to the frame's sides, so it leads.
        None if frame.portrait() && file.width > file.height => {
            RectBox::new(0.0, safe.y, frame.width, safe.height)
        }
        None => named("full")?,
        Some(_) if wide => named("C1:F6")?,
        Some(words) => {
            let top = words.y + words.height + ctx.px(24.0);
            // In a tall frame the picture may run to the sides, so it is large enough to lead.
            if frame.portrait() {
                RectBox::new(0.0, top, frame.width, whole(frame.height * 0.42))
            } else {
                RectBox::new(safe.x, top, safe.width, safe.y + safe.height - top)
            }
        }
    };
    Ok((words, picture))
}

fn device_slide(ctx: &mut Context, given: &Given) -> Result<Built, BlocksError> {
    let frame = ctx.frame;
    let file = &given.media[0];
    let wide = frame.width > frame.height * 1.2;
    let (text_area, picture_area) = device_boxes(ctx, given, wide)?;
    let name = file.name.as_deref().unwrap_or("Product");
    let mut picture = image_layer(file, picture_area, Some("hero"), Some(name));
    // A screen recording drawn too small to read becomes a window onto its busy part, the clip
    // inside drawn large enough to read. The playing clip is the window's motion: it holds still.
    let mut inside = None;
    let off = given.settings.get("region") == Some(&Value::Bool(false));
    let need = if file.video && file.screen && !off {
        // 6% past the bar, so a scene's own drift or a scale never takes it under.
        (1.06 * readable_width(file, frame)).min(SHARP_MOST * file.width)
    } else {
        0.0
    };
    if need > picture.number("width") * 1.05 {
        let region = asked_region(given.settings).or(file.busy).unwrap_or(MIDDLE);
        let window = rect_of(&picture);
        let room = panned((file.width, file.height), window, need / file.width, region);
        let detail = format!("{name} (detail)");
        inside = Some(image_layer(file, room, Some("decor"), Some(&detail)));
        picture = create_layer(
            LayerType::Group,
            json!({
                "name": name, "x": window.x, "y": window.y, "width": window.width,
                "height": window.height, "clipContent": true, "radius": ctx.px(14.0), "role": "hero",
            }),
        );
    }
    let align = if wide { "left" } else { "center" };
    let (text, line) = (given.text("text"), given.text("sub"));
    let (mut head, mut sub) = (None, None);
    if let Some(area) = text_area {
        if let Some(text) = text {
            let step = if wide { "h2" } else { headline_step(text) };
            let share = if line.is_some() { 0.62 } else { 1.0 };
            let room = tall(area, area.height * share);
            let spec = TextSpec {
                align,
                max_lines: if wide { 4 } else { 2 },
                ..TextSpec::new("headline", text, "headline", step, room)
            };
            head = Some(text_layer(ctx, spec)?);
        }
        if let Some(line) = line {
            let share = if text.is_some() { 0.34 } else { 1.0 };
            let room = tall(area, area.height * share);
            let spec = TextSpec {
                align,
                max_lines: 3,
                ..TextSpec::new("sub", line, "subhead", "body", room)
            };
            sub = Some(text_layer(ctx, spec)?);
        }
        let gap = ctx.px(24.0);
        let rows: Vec<Row> = [head.as_mut(), sub.as_mut()]
            .into_iter()
            .flatten()
            .map(|layer| Row { layer, gap })
            .collect();
        column_at(area, rows, if wide { 0.5 } else { 1.0 });
    }
    let style = style_of(
        ctx,
        given.settings,
        &["slide-left", "fade-up", "scale"],
        &[],
    )?;
    // A picture that fills under 40% of the frame stands in a soft pool of accent light, so it
    // is not a small island on an empty frame.
    let window = rect_of(&picture);
    let mut parts = Vec::new();
    if window.width * window.height < 0.4 * frame.width * frame.height {
        let light = stage_light(ctx, window);
        let enter = Enter::at("fade", 0.0).kind(Kind::Large);
        parts.push(Part::new("light", light, enter));
    }
    let main = Part::new("", picture, Enter::at(style, 0.0).kind(Kind::Large).hero());
    if let Some(inside) = inside {
        parts.push(main.still());
        let enter = Enter::with("scale", "", 0.0).kind(Kind::Large).hero();
        parts.push(Part::new("detail", inside, enter).child());
        ctx.used.insert("region");
    } else {
        let screen = screen_of(ctx, file, given.settings);
        parts.push(Part { screen, ..main });
    }
    // The words enter another way than the picture, so the parts never all fade up alike.
    let sub_enter = if head.is_some() {
        Enter::after("fade-up", "headline", -0.2)
    } else {
        Enter::with("fade-up", "", 0.3)
    };
    let head_style = if style == "fade-up" {
        "lines"
    } else {
        "fade-up"
    };
    parts.extend(head.map(|layer| Part::new("headline", layer, Enter::with(head_style, "", 0.25))));
    parts.extend(sub.map(|layer| Part::new("sub", layer, sub_enter)));
    Ok(Built {
        parts,
        promises: vec![Promise::visible_by("")],
        ..Built::default()
    })
}

pub static FEATURE_CALLOUT: Definition = Definition {
    name: "feature-callout",
    group: "promo",
    about: "a card with an accent mark, a feature name and a line about it, and an optional picture; hero: true makes the card fill its slot as the scene's hero",
    copy: &[
        CopyField::text("text", 40, "the feature's name").required(),
        CopyField::text("sub", 110, "a line about the feature"),
    ],
    media: MediaUse::Optional,
    slots: BELOW,
    still: false,
    build: feature_callout,
};

fn feature_callout(ctx: &mut Context, given: &Given) -> Result<Built, BlocksError> {
    // hero: the card fills its slot (or the safe area, when the slot is under a third of the
    // frame) and is the scene's hero, for a promo with no product picture.
    ctx.used.insert("hero");
    let frame = ctx.frame;
    let hero = given.settings.get("hero") == Some(&Value::Bool(true));
    let small = given.area.width * given.area.height < 0.34 * (frame.width * frame.height);
    let outer = if hero && small {
        safe_area(frame.width, frame.height)
    } else {
        given.area
    };
    let inner = inset(outer, ctx.px(if hero { 72.0 } else { 52.0 }));
    let wide = inner.width > inner.height * 1.3;
    let (mut words, mut picture) = (inner, None);
    if let Some(file) = given.media.first() {
        let share = 0.42;
        let name = file.name.as_deref().unwrap_or("Feature picture");
        let room = if wide {
            let gap = ctx.px(36.0);
            words.x = inner.x + inner.width * share + gap;
            words.width = inner.width * (1.0 - share) - gap;
            RectBox {
                width: inner.width * share,
                ..inner
            }
        } else {
            let gap = ctx.px(28.0);
            words.y = inner.y + inner.height * share + gap;
            words.height = inner.height * (1.0 - share) - gap;
            tall(inner, inner.height * share)
        };
        picture = Some(image_layer(file, room, None, Some(name)));
    }
    let align = align_of(ctx, given.settings, &["left"])?;
    let room = RectBox::new(words.x, 0.0, ctx.px(64.0), ctx.px(8.0).max(4.0));
    let mut mark = shape_layer(
        ctx,
        ShapeSpec::new("Accent mark", room, "accent").radius(ctx.px(4.0)),
    );
    let text = given.text("text").unwrap_or_default();
    let step = if hero { headline_step(text) } else { "h2" };
    let share = if given.text("sub").is_some() {
        0.45
    } else {
        0.8
    };
    let room = tall(words, words.height * share);
    let mut title = text_layer(
        ctx,
        TextSpec {
            align,
            max_lines: 2,
            ..TextSpec::new("title", text, "subhead", step, room)
        },
    )?;
    let mut sub = given
        .text("sub")
        .map(|text| {
            let room = tall(words, words.height * 0.45);
            let spec = TextSpec {
                align,
                max_lines: 4,
                ..TextSpec::new("sub", text, "body", "body", room)
            };
            text_layer(ctx, spec)
        })
        .transpose()?;
    let mut rows = vec![
        Row {
            layer: &mut mark,
            gap: 0.0,
        },
        Row {
            layer: &mut title,
            gap: ctx.px(28.0),
        },
    ];
    rows.extend(sub.as_mut().map(|layer| Row {
        layer,
        gap: ctx.px(20.0),
    }));
    let stack = column(words, rows);
    let card = if hero {
        let spec = ShapeSpec::new("Card", outer, "surface")
            .radius(ctx.px(28.0))
            .stroke("accent", ctx.px(3.0).max(2.0));
        let mut card = shape_layer(ctx, spec);
        card.put("role", "hero");
        card
    } else {
        let mut content = vec![&mark, &title];
        content.extend(&picture);
        content.extend(&sub);
        let bounds = bounds_of(&content);
        let room = RectBox::new(
            inner.x,
            bounds.y.min(stack.y),
            inner.width,
            bounds.height.max(stack.height),
        );
        card_around(ctx, room)
    };
    let style = style_of(ctx, given.settings, &["scale", "fade-up"], &[])?;
    let mut parts = vec![Part::new("", card, Enter::at(style, 0.0).kind(Kind::Large))];
    if let (Some(picture), Some(file)) = (picture, given.media.first()) {
        // A screenshot pushes into its region while the card drifts, never past the card's edge.
        let screen = screen_of(ctx, file, given.settings).map(|screen| Screen {
            room: Room::Card,
            ..screen
        });
        let part = Part::new("picture", picture, Enter::with("fade-up", "", 0.15));
        parts.push(Part { screen, ..part });
    }
    parts.push(Part::new(
        "mark",
        mark,
        Enter::after("grow-x", "", -0.2).kind(Kind::Small),
    ));
    parts.push(Part::new(
        "title",
        title,
        Enter::with("fade-up", "mark", 0.05),
    ));
    parts.extend(sub.map(|layer| Part::new("sub", layer, Enter::after("fade-up", "title", -0.15))));
    Ok(Built {
        parts,
        promises: vec![Promise::visible_by("title"), Promise::inside_frame("title")],
        ..Built::default()
    })
}

/// "#RRGGBB" at the start of a color, as red, green and blue from 0 to 1.
fn channels(color: &str) -> Option<[f64; 3]> {
    let digits = color.strip_prefix('#')?;
    let channel = |at: usize| {
        let value = u8::from_str_radix(digits.get(at..at + 2)?, 16).ok()?;
        Some(f64::from(value) / 255.0)
    };
    Some([channel(0)?, channel(2)?, channel(4)?])
}

/// The text color that reads best on `fill`: the look's text or background, or white or black.
fn text_on(ctx: &Context, fill: [f64; 3]) -> String {
    let light = |color: [f64; 3]| {
        let parts = color.map(|value| {
            if value <= 0.03928 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        });
        parts[0] * 0.2126 + parts[1] * 0.7152 + parts[2] * 0.0722
    };
    let behind = light(fill);
    let contrast = |color: [f64; 3]| {
        let own = light(color);
        (own.max(behind) + 0.05) / (own.min(behind) + 0.05)
    };
    let mut best: Option<(&str, f64)> = None;
    for color in [
        ctx.style.paint("text"),
        ctx.style.paint("bg"),
        "#FFFFFF",
        "#0B0B0C",
    ] {
        let Some(reads) = channels(color).map(contrast) else {
            continue;
        };
        if best.is_none_or(|(_, other)| reads > other + 0.5) {
            best = Some((color, reads));
        }
    }
    best.map_or("#FFFFFF", |(color, _)| color).to_string()
}

pub static CALLOUT: Definition = Definition {
    name: "callout",
    group: "promo",
    about: "a focus box over footage: four corner brackets around box [x, y, w, h] (frame pixels; else the slot) and a label on a plate sized to it, above the box (below or inside when the safe area has no room). color: the plate (hex or a look color), corner: bracket length. It keeps still on what it marks",
    copy: &[CopyField::text("text", 40, "the label, such as Keys found").required()],
    media: MediaUse::None,
    slots: Slots {
        landscape: "C2:D4",
        portrait: "B3:E4",
        square: "C2:D4",
    },
    still: true,
    build: callout,
};

fn callout(ctx: &mut Context, given: &Given) -> Result<Built, BlocksError> {
    ctx.used.extend(["box", "color", "corner"]);
    let frame = ctx.frame;
    let asked = given.settings.get("box").and_then(four_numbers);
    let target = asked.map_or(given.area, |[x, y, w, h]| RectBox::new(x, y, w, h));
    let (right, bottom) = (target.x + target.width, target.y + target.height);
    if right <= 0.0 || bottom <= 0.0 || target.x >= frame.width || target.y >= frame.height {
        let [x, y, w, h] = asked.unwrap_or_default();
        return Err(ctx.error(format!(
            "callout box [{x}, {y}, {w}, {h}] is outside the {}×{} frame.",
            frame.width, frame.height
        )));
    }
    let safe = safe_area(frame.width, frame.height);
    let (safe_right, safe_bottom) = (safe.x + safe.width, safe.y + safe.height);
    // Brackets: an L at each corner, two thin bars each, white so they read on any footage.
    let short = target.width.min(target.height);
    let thick = ctx.px(4.0).max(2.0);
    let corner = given.settings.get("corner").and_then(Value::as_f64);
    let corner = corner.unwrap_or_else(|| (short * 0.2).min(ctx.px(96.0)).max(ctx.px(24.0)));
    let arm = whole(corner.min(short / 2.0));
    let (left, top) = (target.x, target.y);
    let bars: Vec<(&str, Object)> = [
        ("tl-h", left, top, arm, thick),
        ("tl-v", left, top, thick, arm),
        ("tr-h", right - arm, top, arm, thick),
        ("tr-v", right - thick, top, thick, arm),
        ("bl-h", left, bottom - thick, arm, thick),
        ("bl-v", left, bottom - arm, thick, arm),
        ("br-h", right - arm, bottom - thick, arm, thick),
        ("br-v", right - thick, bottom - arm, thick, arm),
    ]
    .into_iter()
    .map(|(part, x, y, width, height)| {
        let name = format!("Bracket {part}");
        let room = RectBox::new(x, y, width, height);
        let spec = ShapeSpec::new(&name, room, "#FFFFFF").radius((thick / 2.0).floor());
        (part, shape_layer(ctx, spec))
    })
    .collect();
    // The label is measured, and the plate is sized to it.
    let color = given.settings.string("color");
    let color = if color.is_empty() { "accent" } else { color };
    let fill = ctx.style.paint(color).to_string();
    let Some(light) = channels(&fill) else {
        return Err(ctx.error(format!(
            "callout color \"{color}\" is not a hex color or one of the look's colors ({}).",
            crate::scene::style::COLOR_ROLES.join(", ")
        )));
    };
    let (pad_x, pad_y, gap) = (ctx.px(18.0), ctx.px(8.0), ctx.px(12.0));
    let ink = text_on(ctx, light);
    let room = RectBox::new(0.0, 0.0, safe.width - 2.0 * pad_x, frame.height * 0.2);
    let text = given.text("text").unwrap_or_default();
    let mut label = text_layer(
        ctx,
        TextSpec {
            color: &ink,
            max_lines: 1,
            weight: Some(600.0),
            ..TextSpec::new("label", text, "label", "label", room)
        },
    )?;
    label.put("width", text_width(ctx, &label)? + 6.0);
    let room = RectBox::new(
        0.0,
        0.0,
        label.number("width") + 2.0 * pad_x,
        label.number("height") + 2.0 * pad_y,
    );
    let mut plate = shape_layer(
        ctx,
        ShapeSpec::new("Label plate", room, &fill).radius(ctx.px(10.0)),
    );
    let (width, height) = (plate.number("width"), plate.number("height"));
    // Above the box; below it when the safe area has no room above; else inside its top.
    let above = top - gap - height;
    let below = bottom + gap;
    let inside = above < safe.y && below + height > safe_bottom;
    let y = if above >= safe.y {
        above
    } else if !inside {
        below
    } else {
        between(top + thick + gap, safe.y, safe_bottom - height)
    };
    let x = if inside { left + thick + gap } else { left };
    plate.put("y", whole(y));
    plate.put("x", whole(between(x, safe.x, safe_right - width)));
    label.put("x", plate.number("x") + pad_x);
    label.put("y", plate.number("y") + pad_y);
    let mut drawn: Vec<&Object> = bars.iter().map(|(_, layer)| layer).collect();
    drawn.push(&plate);
    let bounds = bounds_of(&drawn);
    let group = create_layer(
        LayerType::Group,
        json!({
            "name": format!("Callout: {text}"), "x": bounds.x, "y": bounds.y,
            "width": bounds.width, "height": bounds.height,
        }),
    );
    // The box locks on (lands from larger), then the plate grows out and the label fades in.
    let style = style_of(ctx, given.settings, &["slam", "scale"], &[])?;
    let enter = Enter::at(style, 0.0).kind(Kind::Medium);
    let mut parts = vec![Part::new("", group, enter).leave(Leave::Fade)];
    parts.extend(bars.into_iter().map(|(part, layer)| {
        let enter = Enter::with("fade", "", 0.0).kind(Kind::Small);
        Part::new(part, layer, enter).child()
    }));
    let enter = Enter::after("grow-x", "", -0.1).kind(Kind::Small);
    parts.push(Part::new("plate", plate, enter).child());
    parts.push(Part::new("label", label, Enter::after("fade", "plate", -0.12)).child());
    Ok(Built {
        parts,
        promises: vec![Promise::visible_by("label"), Promise::inside_frame("label")],
        ..Built::default()
    })
}

pub static PRICE_POP: Definition = Definition {
    name: "price-pop",
    group: "promo",
    about: "a price pops in large in the accent color, with a label chip above and a line under it",
    copy: &[
        CopyField::text("price", 16, "the price, such as $29 or €9/mo").required(),
        CopyField::text("text", 48, "what the price buys"),
        CopyField::text("label", 24, "a chip above the price, such as Launch price"),
    ],
    media: MediaUse::None,
    slots: Slots {
        landscape: "B2:E5",
        portrait: "A1:F4",
        square: "A2:F5",
    },
    still: false,
    build: price_pop,
};

fn price_pop(ctx: &mut Context, given: &Given) -> Result<Built, BlocksError> {
    let price = given.text("price").unwrap_or_default();
    if !price.contains(|letter: char| letter.is_ascii_digit()) {
        return Err(ctx.error("price-pop: copy.price needs a number, such as $29."));
    }
    let align = align_of(ctx, given.settings, &["center", "left"])?;
    let mut chip = given
        .text("label")
        .map(|text| {
            let spec = PillSpec {
                text,
                role: "caption",
                step: "label",
                area: given.top(0.18),
                pad_x: 30.0,
                pad_y: 12.0,
                uppercase: true,
            };
            pill_with_text(ctx, spec)
        })
        .transpose()?;
    let mut price = text_layer(
        ctx,
        TextSpec {
            size: Some(whole(ctx.style.size("display") * 1.25)),
            align,
            color: "accent",
            max_lines: 1,
            ..TextSpec::new("price", price, "headline", "display", given.top(0.5))
        },
    )?;
    let mut line = given
        .text("text")
        .map(|text| {
            let spec = TextSpec {
                align,
                max_lines: 2,
                ..TextSpec::new("text", text, "subhead", "body", given.top(0.25))
            };
            text_layer(ctx, spec)
        })
        .transpose()?;
    let mut rows: Vec<Row> = Vec::new();
    rows.extend(chip.as_mut().map(|chip| Row {
        layer: &mut chip.shape,
        gap: 0.0,
    }));
    rows.push(Row {
        layer: &mut price,
        gap: ctx.px(24.0),
    });
    rows.extend(line.as_mut().map(|layer| Row {
        layer,
        gap: ctx.px(20.0),
    }));
    column(given.area, rows);
    if let Some(chip) = &mut chip {
        chip.settle();
        if align == "center" {
            chip.center_in(given.area);
        }
    }
    // The price comes first (people read the headline first); the chip lands just after.
    let chip_enter = if line.is_some() {
        Enter::with("scale", "text", 0.0)
    } else {
        Enter::with("scale", "", 0.18)
    };
    let mut parts = vec![Part::new(
        "",
        price,
        Enter::at("pop", 0.0).kind(Kind::Headline),
    )];
    parts.extend(line.map(|layer| Part::new("text", layer, Enter::after("fade-up", "", -0.15))));
    if let Some(chip) = chip {
        parts.push(Part::new("chip", chip.shape, chip_enter.kind(Kind::Small)));
        parts.push(Part::new(
            "label",
            chip.label,
            Enter::with("fade", "chip", 0.0),
        ));
    }
    Ok(Built {
        parts,
        promises: Promise::usual(),
        ..Built::default()
    })
}

pub static CTA_END: Definition = Definition {
    name: "cta-end",
    group: "promo",
    about: "the call to action in an accent button, with an optional address or line under it, over the video's own shot (media: it fills the frame, shaded only behind the words, and pushes in; blurred if too small to stay sharp); it stays to the end",
    copy: &[
        CopyField::text("text", 28, "the call to action, such as Start free").required(),
        CopyField::text("sub", 48, "an address or a short line, such as kino.app"),
    ],
    media: MediaUse::Optional,
    slots: Slots {
        landscape: "B3:E5",
        portrait: "A2:F4",
        square: "A2:F5",
    },
    still: false,
    build: cta_end,
};

fn cta_end(ctx: &mut Context, given: &Given) -> Result<Built, BlocksError> {
    let area = given.area;
    let mut pill = pill_with_text(
        ctx,
        PillSpec {
            text: given.text("text").unwrap_or_default(),
            role: "cta",
            step: "h2",
            area: given.top(0.45),
            pad_x: 56.0,
            pad_y: 26.0,
            uppercase: false,
        },
    )?;
    let mut sub = given
        .text("sub")
        .map(|text| {
            let spec = TextSpec {
                align: "center",
                max_lines: 2,
                ..TextSpec::new("sub", text, "cta", "body", given.top(0.25))
            };
            text_layer(ctx, spec)
        })
        .transpose()?;
    let mut rows = vec![Row {
        layer: &mut pill.shape,
        gap: 0.0,
    }];
    rows.extend(sub.as_mut().map(|layer| Row {
        layer,
        gap: ctx.px(34.0),
    }));
    column(area, rows);
    pill.center_in(area);
    pill.settle();
    // The end over the video's own shot: it fills the frame and pushes in.
    let file = given.media.first();
    let mut parts = Vec::new();
    if let Some(file) = file {
        let mut words = vec![&pill.shape];
        words.extend(&sub);
        parts = full_frame(ctx, file, bounds_of(&words));
    }
    let start = if file.is_some() { 0.2 } else { 0.0 };
    parts.push(Part::new(
        "button",
        pill.shape,
        Enter::at("scale", start).kind(Kind::Medium),
    ));
    parts.push(Part::new(
        "",
        pill.label,
        Enter::with("fade-up", "button", 0.08),
    ));
    parts.extend(sub.map(|layer| Part::new("sub", layer, Enter::after("fade-up", "", -0.1))));
    Ok(Built {
        parts,
        promises: Promise::usual(),
        ..Built::default()
    })
}

/// A picture or clip covering the frame; it pushes into its middle (a screen's busy part) while
/// it holds. A screen recording is drawn large enough to read; a file too small to cover the
/// frame sharp is blurred into a backdrop instead of drawn soft. Only the band behind the words
/// is shaded, so the shot keeps its full strength above and below.
fn full_frame(ctx: &Context, file: &Media, words: RectBox) -> Vec<Part> {
    let frame = ctx.frame;
    let known = file.width > 0.0;
    let or = |size: f64, other: f64| if size > 0.0 { size } else { other };
    let sized = Media {
        width: or(file.width, frame.width),
        height: or(file.height, frame.height),
        ..file.clone()
    };
    let mut scale = (frame.width / sized.width).max(frame.height / sized.height);
    if file.video && file.screen {
        scale = scale.max(readable_width(&sized, frame) / sized.width);
    }
    let region = file
        .busy
        .filter(|_| file.screen)
        .unwrap_or([35.0, 35.0, 30.0, 30.0]);
    let window = RectBox::new(0.0, 0.0, frame.width, frame.height);
    let room = panned((sized.width, sized.height), window, scale, region);
    let name = file.name.as_deref().unwrap_or("Shot");
    let mut shot = image_layer(file, room, Some("background"), Some(name));
    // It pushes about the frame's middle (the region is panned there), so no corner travels fast.
    let focus = [
        100.0 * (frame.width / 2.0 - room.x) / room.width,
        100.0 * (frame.height / 2.0 - room.y) / room.height,
        0.0,
        0.0,
    ];
    if known && scale > SHARP_MOST {
        shot.put("blur", ctx.px(24.0).max(18.0));
    }
    // A band from a margin above the words to a margin below, clear at both edges, half opaque
    // behind the words.
    let margin = ctx.px(120.0);
    let top = whole(words.y - margin).max(0.0);
    let bottom = whole(words.y + words.height + margin).min(frame.height);
    let fade = round_to(margin / (bottom - top).max(1.0), 2).min(0.45);
    let room = RectBox::new(0.0, top, frame.width, bottom - top);
    let mut veil = shape_layer(ctx, ShapeSpec::new("Dim", room, "#0B0B0C8C"));
    veil.put(
        "fill",
        json!({"type": "linear", "angle": 90.0, "stops": [
            {"offset": 0.0, "color": "#0B0B0C00"},
            {"offset": fade, "color": "#0B0B0C8C"},
            {"offset": 1.0 - fade, "color": "#0B0B0C8C"},
            {"offset": 1.0, "color": "#0B0B0C00"},
        ]}),
    );
    let shot = Part::new("shot", shot, Enter::at("fade", 0.0).kind(Kind::Large));
    let veil = Part::new(
        "dim",
        veil,
        Enter::with("fade", "shot", 0.0).kind(Kind::Large),
    );
    vec![
        shot.still().leave(Leave::Fade).screen(Screen {
            busy: file.busy,
            focus: Some(focus),
            ..Screen::default()
        }),
        veil.still().leave(Leave::Fade),
    ]
}

pub static SCREEN_DETAIL: Definition = Definition {
    name: "screen-detail",
    group: "promo",
    about: "a screenshot fills the frame; the camera pushes into one region (region [x, y, w, h] in % of the picture, else its busiest part) while the rest dims and blurs and the region lifts slightly",
    copy: &[],
    media: MediaUse::Required,
    slots: ANYWHERE,
    still: true,
    build: screen_detail,
};

fn screen_detail(ctx: &mut Context, given: &Given) -> Result<Built, BlocksError> {
    ctx.used.insert("region");
    let frame = ctx.frame;
    let file = &given.media[0];
    let region = asked_region(given.settings).or(file.busy).unwrap_or(MIDDLE);
    // The picture covers the frame, panned so the region's middle is as near the frame's middle
    // as the cover allows.
    let cover = (frame.width / file.width).max(frame.height / file.height);
    let window = RectBox::new(0.0, 0.0, frame.width, frame.height);
    let shot = panned((file.width, file.height), window, cover, region);
    let place = |x: f64, y: f64| {
        (
            shot.x + shot.width * x / 100.0,
            shot.y + shot.height * y / 100.0,
        )
    };
    let image = |name: &str, role: &str| {
        create_layer(
            LayerType::Image,
            json!({
                "name": name, "src": file.src, "x": shot.x, "y": shot.y,
                "width": shot.width, "height": shot.height, "role": role,
            }),
        )
    };
    // The lifted part stays in the safe area.
    let safe = safe_area(frame.width, frame.height);
    let (safe_right, safe_bottom) = (safe.x + safe.width, safe.y + safe.height);
    let (x0, y0) = place(region[0], region[1]);
    let (x1, y1) = place(region[0] + region[2], region[1] + region[3]);
    let x0 = between(x0, safe.x, safe_right - 40.0);
    let y0 = between(y0, safe.y, safe_bottom - 40.0);
    let x1 = between(x1, x0 + 40.0, safe_right);
    let y1 = between(y1, y0 + 40.0, safe_bottom);
    let card_area = RectBox::new(whole(x0), whole(y0), whole(x1 - x0), whole(y1 - y0));
    // The lifted card and its shadow push about the same point as the picture, so the lifted
    // copy stays on it.
    let middle = place(region[0] + region[2] / 2.0, region[1] + region[3] / 2.0);
    let focus = [
        100.0 * (middle.0 - card_area.x) / card_area.width,
        100.0 * (middle.1 - card_area.y) / card_area.height,
        0.0,
        0.0,
    ];
    let veil = shape_layer(ctx, ShapeSpec::new("Dim", window, "#0B0B0C99"));
    let radius = ctx.px(14.0);
    let lift = 1.06;
    let mut plate = shape_layer(
        ctx,
        ShapeSpec::new("Lift shadow", card_area, "#000000").radius(radius),
    );
    plate.put("scaleX", lift);
    plate.put("scaleY", lift);
    plate.put(
        "shadow",
        json!({"color": "#00000099", "x": 0.0, "y": ctx.px(24.0), "blur": ctx.px(64.0)}),
    );
    let card = create_layer(
        LayerType::Group,
        json!({
            "name": "Detail", "x": card_area.x, "y": card_area.y, "width": card_area.width,
            "height": card_area.height, "clipContent": true, "radius": radius,
            "scaleX": lift, "scaleY": lift, "role": "decor",
        }),
    );
    let grow = animation(
        "Lift",
        "custom",
        0.0,
        0.6,
        json!([0.16, 1.0, 0.3, 1.0]),
        json!({"scaleX": 1.0, "scaleY": 1.0}),
        json!({"scaleX": lift, "scaleY": lift}),
    );
    let soft = animation(
        "Soften",
        "custom",
        0.0,
        1.0,
        json!([0.45, 0.0, 0.55, 1.0]),
        json!({"blur": 0.0}),
        json!({"blur": ctx.px(12.0)}),
    );
    let pushes = |focus: [f64; 4]| Screen {
        busy: file.busy,
        focus: Some(focus),
        ..Screen::default()
    };
    let name = file.name.as_deref().unwrap_or("Screen");
    let together = || Enter::with("fade", "dim", 0.0).kind(Kind::Large);
    let picture = image(name, "hero");
    Ok(Built {
        parts: vec![
            // The picture fades out in place over about the same time as the rest, so nothing
            // slips off its region.
            Part::new("screen", picture, Enter::at("scale", 0.0).kind(Kind::Large))
                .leave(Leave::Fade)
                .screen(pushes(region)),
            Part::new(
                "dim",
                veil,
                Enter::after("fade", "screen", 0.35).kind(Kind::Large),
            ),
            Part::new("shadow", plate, together()).screen(pushes(focus)),
            Part::new("", card, together()).screen(pushes(focus)),
            Part::new(
                "detail",
                image("Detail picture", "decor"),
                Enter::with("fade", "", 0.0).kind(Kind::Small),
            )
            .child(),
        ],
        extras: vec![
            Extra::with("screen", "soften", "dim", soft),
            Extra::with("shadow", "lift", "shadow", grow.clone()),
            Extra::with("", "lift", "", grow),
        ],
        promises: vec![Promise::visible_by("")],
        hold: 1.6,
    })
}
