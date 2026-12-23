//! What the recipes build with: seeded choices, text that fits its slot, shapes, pictures, and
//! entrances and exits timed for what moves. The same settings and seed give the same layers.
use super::style::{Face, Frame, Style, duration_of, easing_of, type_floor};
use super::values::{
    Fields, Object, create_layer, cut, length_of, object, round, round_to, short, whole,
};
use crate::BlocksError;
use crate::formats::RectBox;
use kino_schema::LayerType;
use kino_text::{FontRegistry, FontSpec, TextCase, TextLayoutInput, TextResize, layout_text};
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// A seeded random source (mulberry32): the same seed always gives the same choices.
#[derive(Debug, Clone)]
pub struct Seeded {
    state: u32,
}

impl Seeded {
    pub fn new(seed: f64) -> Self {
        let seed = if seed.is_finite() && seed != 0.0 {
            seed.floor()
        } else {
            1.0
        };
        // The product of two whole numbers, kept to 32 bits as a double keeps it.
        let product = (seed * 2_654_435_761.0).rem_euclid(4_294_967_296.0);
        Self {
            state: product as u32,
        }
    }

    pub fn roll(&mut self) -> f64 {
        self.state = self.state.wrapping_add(0x6d2b_79f5);
        let mut value = self.state;
        value = (value ^ (value >> 15)).wrapping_mul(value | 1);
        value ^= value.wrapping_add((value ^ (value >> 7)).wrapping_mul(value | 61));
        f64::from(value ^ (value >> 14)) / 4_294_967_296.0
    }

    pub fn pick<T: Copy>(&mut self, list: &[T]) -> T {
        let index = (self.roll() * list.len() as f64) as usize;
        list[index % list.len()]
    }

    pub fn between(&mut self, low: f64, high: f64) -> f64 {
        low + (high - low) * self.roll()
    }
}

/// An uploaded picture or clip a recipe uses.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Media {
    pub id: String,
    pub src: String,
    pub name: Option<String>,
    pub video: bool,
    pub width: f64,
    pub height: f64,
    /// Seconds of a clip; 0 when unknown.
    pub duration: f64,
    /// The busiest part of a screenshot: [x, y, width, height] in percent.
    pub busy: Option<[f64; 4]>,
    /// A screenshot or a screen recording, not a photo or camera footage.
    pub screen: bool,
    /// A recording's width in screen points, when known.
    pub points: Option<f64>,
}

/// The brand's logo: a picture, or a word.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Logo {
    pub media: Option<Media>,
    pub text: Option<String>,
}

/// What every step of a recipe needs.
pub struct Context<'a> {
    pub recipe: &'static str,
    pub style: &'a Style,
    pub frame: Frame,
    pub fonts: &'a FontRegistry,
    /// Reduced motion: fades only.
    pub reduced: bool,
    pub logo: Option<Logo>,
    pub rng: Seeded,
    /// The choices this recipe offers (align, enter, ...), noted as it reads them.
    pub used: BTreeSet<&'static str>,
}

impl Context<'_> {
    /// `pixels` in a frame with a 1080 short side, scaled to this frame.
    pub fn px(&self, pixels: f64) -> f64 {
        whole(pixels * self.style.scale).max(1.0)
    }

    pub fn error(&self, message: impl std::fmt::Display) -> BlocksError {
        BlocksError::Recipe(message.to_string())
    }

    /// The smooth curve moves and fades ride on, in the style's feel.
    pub fn move_easing(&self) -> Value {
        json!(easing_of("move", self.style.feel.intensity))
    }
}

/// A color with an alpha from 0 to 1 ("#FF6B4A" at 0.2 is "#FF6B4A33").
pub(crate) fn with_alpha(hex: &str, alpha: f64) -> String {
    let byte = whole(alpha.clamp(0.0, 1.0) * 255.0) as u8;
    format!("{}{byte:02x}", hex.get(..7).unwrap_or(hex))
}

// ---- motion timing ------------------------------------------------------------------------

/// What an entrance moves, which decides how long it takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Letters,
    Words,
    Lines,
    Text,
    Headline,
    Logo,
    Large,
    Medium,
    Small,
}

impl Kind {
    fn band(self) -> &'static str {
        match self {
            Self::Letters | Self::Small => "micro",
            Self::Headline | Self::Logo | Self::Large => "emphasis",
            _ => "standard",
        }
    }
}

/// The kind of a shape or picture, by how much of the frame it covers.
fn size_kind(ctx: &Context, layer: &Object) -> Kind {
    let area = layer.number("width") * layer.number("height");
    let share = area / (ctx.frame.width * ctx.frame.height);
    if share >= 0.25 {
        Kind::Large
    } else if share >= 0.01 {
        Kind::Medium
    } else {
        Kind::Small
    }
}

const HERO: (f64, f64) = (0.5, 2.0);
const STANDARD: (f64, f64) = (0.3, 1.1);
const MICRO: (f64, f64) = (0.15, 0.5);

/// The shortest and longest seconds `check` accepts for a motion of `layer` moving by `unit`.
fn band_for(ctx: &Context, layer: &Object, unit: &str) -> (f64, f64) {
    match unit {
        "letters" => return MICRO,
        "words" | "lines" => return STANDARD,
        _ => {}
    }
    let role = layer.string("role");
    if role == "logo" {
        return (0.3, 2.0);
    }
    if matches!(role, "hero" | "background" | "headline") {
        return HERO;
    }
    if is_text(layer) {
        let large = layer.number("fontSize") >= type_floor(ctx.frame).headline;
        return if large { HERO } else { STANDARD };
    }
    match size_kind(ctx, layer) {
        Kind::Large => HERO,
        Kind::Medium => STANDARD,
        _ => MICRO,
    }
}

// An entrance's length kept in its band, and long enough that its exit can meet the exit band.
fn fit_band(ctx: &Context, layer: &Object, unit: &str, duration: f64) -> f64 {
    let (low, high) = band_for(ctx, layer, unit);
    let exit_low = band_for(ctx, layer, "layer").0 * 0.55 + 0.005;
    let fitted = low.max(duration).max(exit_low / 0.72).min(high);
    (fitted * 100.0 - 1e-6).ceil() / 100.0
}

/// Seconds an exit takes after an entrance of `length` seconds: about 65% of it.
pub(crate) fn exit_length(ctx: &Context, layer: &Object, length: f64) -> f64 {
    let (low, high) = band_for(ctx, layer, "layer");
    let shortest = (length * 0.56).max(low * 0.55 + 0.005);
    let longest = (length * 0.74).min(high * 0.75 - 0.005);
    round(longest.min(shortest.max(length * 0.65)).max(0.12))
}

/// Seconds between neighbors, so `units` of them start within `spread` seconds.
fn stagger_for(units: usize, spread: f64, most: f64) -> f64 {
    if units <= 1 {
        return 0.0;
    }
    round_to(most.min(spread / (units - 1) as f64), 4)
}

/// Seconds a text needs to be read: 20 characters a second, at least 20 frames at 30 fps.
pub(crate) fn read_seconds(text: &str) -> f64 {
    (length_of(text) as f64 / 20.0).max(20.0 / 30.0)
}

// ---- layers -------------------------------------------------------------------------------

pub fn is_text(layer: &Object) -> bool {
    layer.string("type") == "text"
}

/// What `text_layer` writes, and where.
#[derive(Clone)]
pub struct TextSpec<'a> {
    pub part: &'a str,
    pub text: &'a str,
    pub role: &'a str,
    pub step: &'a str,
    /// The size to start from; the step's size when left out.
    pub size: Option<f64>,
    pub area: RectBox,
    pub align: &'a str,
    pub valign: &'a str,
    pub color: &'a str,
    pub weight: Option<f64>,
    pub line_height: Option<f64>,
    pub max_lines: usize,
    pub uppercase: bool,
    pub name: Option<&'a str>,
    /// The look's face to use, "display" or "body"; by role and step when left out.
    pub face: Option<&'a str>,
    /// A font to use in place of the look's face (one the move asked for by family).
    pub font: Option<&'a Face>,
}

impl<'a> TextSpec<'a> {
    pub fn new(part: &'a str, text: &'a str, role: &'a str, step: &'a str, area: RectBox) -> Self {
        Self {
            part,
            text,
            role,
            step,
            size: None,
            area,
            align: "left",
            valign: "top",
            color: "text",
            weight: None,
            line_height: None,
            max_lines: usize::MAX,
            uppercase: false,
            name: None,
            face: None,
            font: None,
        }
    }
}

fn layout_input(layer: &Object) -> TextLayoutInput {
    let source = layer.string("fontSource");
    TextLayoutInput {
        text: layer.string("text").to_string(),
        font: FontSpec {
            family: layer.string("fontFamily").to_string(),
            source: (!source.is_empty()).then(|| source.to_string()),
            weight: layer.number("fontWeight") as _,
            style: if layer.string("fontStyle") == "italic" {
                kino_text::FontStyle::Italic
            } else {
                kino_text::FontStyle::Normal
            },
            ..Default::default()
        },
        font_size: layer.number("fontSize"),
        width: layer.number("width"),
        height: layer.number("height"),
        letter_spacing: layer.number("letterSpacing"),
        line_height: Some(layer.number("lineHeight")),
        text_resize: TextResize::Height,
        text_case: if layer.string("textCase") == "upper" {
            TextCase::Upper
        } else {
            TextCase::None
        },
        ..Default::default()
    }
}

/// How a text came out at one size and width.
#[derive(Clone)]
struct Tried {
    text: String,
    size: f64,
    /// The width it was wrapped to.
    width: f64,
    room: f64,
    inset: f64,
    height: f64,
    lines: usize,
    widest: f64,
    fits: bool,
}

/// Measures one text at many sizes and widths.
struct Fitter<'a> {
    input: TextLayoutInput,
    fonts: &'a FontRegistry,
    area: RectBox,
    max_lines: usize,
}

impl Fitter<'_> {
    /// (height, lines, widest line) of `text` at this size and width.
    fn measure(
        &mut self,
        text: &str,
        size: f64,
        width: f64,
    ) -> Result<(f64, usize, f64), BlocksError> {
        self.input.text = text.to_string();
        self.input.font_size = size;
        self.input.width = width;
        measure(&self.input, self.fonts)
    }

    fn at(&mut self, size: f64, text: &str) -> Result<Tried, BlocksError> {
        // Some letters draw a little past their advance, so the text keeps a small inset.
        let inset = (size * 0.04).ceil();
        let room = (self.area.width - 2.0 * inset).floor().max(1.0);
        let (height, lines, widest) = self.measure(text, size, room)?;
        Ok(Tried {
            text: text.to_string(),
            size,
            width: room,
            room,
            inset,
            height,
            lines,
            widest,
            fits: height <= self.area.height + 0.5
                && widest <= room + 0.5
                && lines <= self.max_lines,
        })
    }
}

fn measure(
    input: &TextLayoutInput,
    fonts: &FontRegistry,
) -> Result<(f64, usize, f64), BlocksError> {
    let layout =
        layout_text(input, fonts).map_err(|error| BlocksError::Recipe(error.to_string()))?;
    let widest = layout
        .lines
        .iter()
        .fold(0.0, |most, line| line.width.max(most));
    Ok((layout.height, layout.lines.len(), widest))
}

/// A text layer that fits its area: it starts at the look's size for the step and gets smaller
/// until it fits, never under the smallest size allowed for its role. A text that cannot fit is
/// refused with how much to shorten it.
pub(crate) fn text_layer(ctx: &Context, spec: TextSpec) -> Result<Object, BlocksError> {
    let style = ctx.style;
    let floor = type_floor(ctx.frame);
    let headline = matches!(spec.role, "headline" | "hero");
    let large_step = matches!(spec.step, "display" | "h1" | "h2");
    let minimum = if headline { floor.headline } else { floor.body };
    let font: &Face = if let Some(font) = spec.font {
        font
    } else if let Some(face) = spec.face {
        if face == "display" {
            &style.faces.display
        } else {
            &style.faces.body
        }
    } else if headline || large_step {
        &style.faces.display
    } else {
        &style.faces.body
    };
    let value = spec.text.split_whitespace().collect::<Vec<_>>().join(" ");
    if value.is_empty() {
        return Err(ctx.error(format!("{} needs text for {}.", ctx.recipe, spec.part)));
    }
    let tracking = if large_step {
        style.tracking * 100.0
    } else {
        0.0
    };
    let mut layer = create_layer(
        LayerType::Text,
        json!({
            "name": spec.name.map_or_else(|| short(&value, 40), str::to_string),
            "role": spec.role,
            "fontFamily": font.family,
            "fontSource": font.source,
            "fontWeight": spec.weight.unwrap_or(font.weight),
            "fontStyle": font.style,
            "fill": style.paint(spec.color),
            "textAlign": spec.align,
            "verticalAlign": "top",
            "textResize": "height",
            "lineHeight": spec.line_height.unwrap_or(if headline || large_step { 1.08 } else { 1.3 }),
            "letterSpacing": round_to(tracking, 2),
            "textCase": if spec.uppercase { "upper" } else { "normal" },
        }),
    );
    let area = spec.area;
    let mut fitter = Fitter {
        input: layout_input(&layer),
        fonts: ctx.fonts,
        area,
        max_lines: spec.max_lines,
    };
    let mut size = spec.size.unwrap_or(style.size(spec.step)).max(minimum);
    for _ in 0..40 {
        let found = fitter.at(size, &value)?;
        if found.fits {
            let (made, mut width) = balanced(&mut fitter, found, &value, minimum)?;
            // The layer is as wide as its longest line (plus a space, so wrapping stays).
            let snug = width.min((made.widest + made.size * 0.4).ceil());
            if snug < width && fitter.measure(&made.text, made.size, snug)?.1 == made.lines {
                width = snug;
            }
            let x = match spec.align {
                "center" => area.x + (area.width - width) / 2.0,
                "right" => area.x + area.width - made.inset - width,
                _ => area.x + made.inset,
            };
            let anchor = match spec.valign {
                "middle" => 0.5,
                "bottom" => 1.0,
                _ => 0.0,
            };
            layer.put("text", made.text);
            layer.put("fontSize", made.size);
            layer.put("x", whole(x));
            layer.put("y", whole(area.y + (area.height - made.height) * anchor));
            layer.put("width", width);
            layer.put("height", made.height.ceil());
            // How many lines it has, for the entrance; the runner takes it out again.
            layer.put("lines", made.lines as f64);
            return Ok(layer);
        }
        if size <= minimum {
            break;
        }
        size = minimum.max((size * 0.93).floor());
    }
    let room = (length_of(&value) as f64 * 0.6).floor().max(4.0);
    let shown = if length_of(&value) > 50 {
        format!("{}…", cut(&value, 47))
    } else {
        value
    };
    Err(BlocksError::TextTooLong(format!(
        "{}: \"{shown}\" does not fit its slot at the smallest allowed size ({minimum}px). Shorten it to about {room} characters, or give a larger slot.",
        ctx.recipe
    )))
}

// The pieces a short title may break between: its words, and the parts of a hyphenated word.
fn pieces_of(words: &[&str]) -> Vec<String> {
    let mut pieces = Vec::new();
    for word in words {
        let mut piece = String::new();
        for letter in word.chars() {
            if piece.ends_with('-') && letter != '-' {
                pieces.push(std::mem::take(&mut piece));
            }
            piece.push(letter);
        }
        pieces.push(piece);
    }
    pieces
}

// Pieces on one line: a space between words, nothing after a hyphen.
fn joined(pieces: &[String]) -> String {
    let mut text = String::new();
    for piece in pieces {
        if !text.is_empty() && !text.ends_with('-') {
            text.push(' ');
        }
        text.push_str(piece);
    }
    text
}

// Every way to put `pieces` on 2 to `most` lines, in order.
fn splits_of(pieces: &[String], most: usize) -> Vec<Vec<String>> {
    fn walk(rest: &[String], lines: &[String], most: usize, found: &mut Vec<Vec<String>>) {
        if rest.is_empty() {
            if lines.len() >= 2 {
                found.push(lines.to_vec());
            }
            return;
        }
        if lines.len() == most {
            return;
        }
        for take in 1..=rest.len() {
            let mut next = lines.to_vec();
            next.push(joined(&rest[..take]));
            walk(&rest[take..], &next, most, found);
        }
    }
    let mut found = Vec::new();
    walk(pieces, &[], most, &mut found);
    found
}

/// Even lines for a text that wraps. A title of one to three words gets smaller (to 78%) until
/// it fits one line, else its words go on lines chosen here, as even as can be. A longer text
/// gets the narrowest width that keeps its number of lines, so it never ends in one short word.
fn balanced(
    fitter: &mut Fitter,
    found: Tried,
    value: &str,
    minimum: f64,
) -> Result<(Tried, f64), BlocksError> {
    if found.lines < 2 {
        let room = found.room;
        return Ok((found, room));
    }
    let words: Vec<&str> = value.split(' ').collect();
    if words.len() <= 3 {
        let mut sizes = vec![found.size];
        while *sizes.last().unwrap_or(&minimum) > minimum {
            let last = sizes[sizes.len() - 1];
            sizes.push(minimum.max((last * 0.95).floor()));
        }
        let least = minimum.max(whole(found.size * 0.78));
        for &size in sizes.iter().filter(|size| **size >= least) {
            let one = fitter.at(size, value)?;
            if one.fits && one.lines == 1 {
                let room = one.room;
                return Ok((one, room));
            }
        }
        let pieces = pieces_of(&words);
        let splits = splits_of(&pieces, fitter.max_lines.min(3));
        for &size in sizes.iter().filter(|_| pieces.len() >= 2) {
            let mut best: Option<(Tried, (usize, usize, f64))> = None;
            for split in &splits {
                let made = fitter.at(size, &split.join("\n"))?;
                // Each typed line must fit on its own line.
                if !made.fits || made.lines != split.len() {
                    continue;
                }
                // Fewest breaks inside a word, then fewest lines, then the most even lines.
                let inside = split.iter().filter(|line| line.ends_with('-')).count();
                let rank = (inside, split.len(), made.widest);
                if best.as_ref().is_none_or(|(_, other)| rank < *other) {
                    best = Some((made, rank));
                }
            }
            if let Some((made, _)) = best {
                let room = made.room;
                return Ok((made, room));
            }
        }
        let room = found.room;
        return Ok((found, room));
    }
    let mut fits_at = |width: f64| {
        Ok::<_, BlocksError>(fitter.measure(value, found.size, width)?.1 <= found.lines)
    };
    let mut low = (found.widest / found.lines as f64).floor().max(1.0);
    let mut high = found.room;
    if fits_at(low)? {
        high = low;
    }
    while high - low > 2.0 {
        let middle = ((low + high) / 2.0).floor();
        if fits_at(middle)? {
            high = middle;
        } else {
            low = middle;
        }
    }
    let width = found.room.min(high + 2.0);
    let (height, lines, widest) = fitter.measure(value, found.size, width)?;
    let made = Tried {
        width,
        height,
        lines,
        widest,
        ..found
    };
    let width = made.width;
    Ok((made, width))
}

/// The widest line of a text layer, in pixels.
pub(crate) fn text_width(ctx: &Context, layer: &Object) -> Result<f64, BlocksError> {
    Ok(measure(&layout_input(layer), ctx.fonts)?.2.ceil())
}

/// One layer of a `column`, with the space above it (the column's gap when left out).
pub struct Row<'a> {
    pub layer: &'a mut Object,
    pub gap: f64,
}

/// Stacks layers top to bottom in the middle of `area`. A row's gap is the space above it (the
/// first one's is ignored). Returns the box of the stack.
pub fn column(area: RectBox, rows: Vec<Row>) -> RectBox {
    column_at(area, rows, 0.5)
}

/// `column` with `share` of the free height above the stack: 0 at the top, 1 at the bottom.
pub(crate) fn column_at(area: RectBox, rows: Vec<Row>, share: f64) -> RectBox {
    let total: f64 = rows
        .iter()
        .enumerate()
        .map(|(index, row)| row.layer.number("height") + if index > 0 { row.gap } else { 0.0 })
        .sum();
    let mut y = area.y + (area.height - total) * share;
    let top = whole(y);
    for (index, row) in rows.into_iter().enumerate() {
        if index > 0 {
            y += row.gap;
        }
        row.layer.put("y", whole(y));
        y += row.layer.number("height");
    }
    RectBox::new(area.x, top, area.width, whole(total))
}

/// Moves a layer sideways in `area`: left, center or right.
pub(crate) fn align_in(layer: &mut Object, area: RectBox, align: &str) {
    let free = area.width - layer.number("width");
    let share = match align {
        "center" => 0.5,
        "right" => 1.0,
        _ => 0.0,
    };
    layer.put("x", whole(area.x + free * share));
}

/// What `shape_layer` draws.
pub struct ShapeSpec<'a> {
    pub ellipse: bool,
    pub area: RectBox,
    /// A color role or a hex color.
    pub color: &'a str,
    pub radius: f64,
    pub name: &'a str,
    pub opacity: f64,
    /// An inside outline: its color and width.
    pub stroke: Option<(&'a str, f64)>,
}

impl<'a> ShapeSpec<'a> {
    pub fn new(name: &'a str, area: RectBox, color: &'a str) -> Self {
        Self {
            ellipse: false,
            area,
            color,
            radius: 0.0,
            name,
            opacity: 1.0,
            stroke: None,
        }
    }
    pub fn ellipse(name: &'a str, area: RectBox, color: &'a str) -> Self {
        Self {
            ellipse: true,
            ..Self::new(name, area, color)
        }
    }
    pub fn radius(self, radius: f64) -> Self {
        Self { radius, ..self }
    }
    pub fn stroke(self, color: &'a str, width: f64) -> Self {
        Self {
            stroke: Some((color, width)),
            ..self
        }
    }
}

/// A rectangle or an ellipse that decorates.
pub(crate) fn shape_layer(ctx: &Context, spec: ShapeSpec) -> Object {
    let area = spec.area;
    let mut fields = object(json!({
        "name": spec.name, "role": "decor",
        "x": whole(area.x), "y": whole(area.y),
        "width": whole(area.width).max(1.0), "height": whole(area.height).max(1.0),
        "fill": ctx.style.paint(spec.color), "radius": spec.radius, "opacity": spec.opacity,
    }));
    if let Some((color, width)) = spec.stroke {
        fields.put("stroke", ctx.style.paint(color));
        fields.put("strokeWidth", width);
        fields.put("strokeAlign", "inside");
    }
    let layer_type = if spec.ellipse {
        LayerType::Ellipse
    } else {
        LayerType::Rectangle
    };
    create_layer(layer_type, Value::Object(fields))
}

/// A picture or clip fitted in `area`, keeping its proportions, in the middle of it.
pub(crate) fn image_layer(
    media: &Media,
    area: RectBox,
    role: Option<&str>,
    name: Option<&str>,
) -> Object {
    let width = if media.width > 0.0 {
        media.width
    } else {
        area.width
    };
    let height = if media.height > 0.0 {
        media.height
    } else {
        area.height
    };
    let scale = (area.width / width).min(area.height / height);
    let (w, h) = (whole(width * scale), whole(height * scale));
    let mut fields = object(json!({
        "name": name.or(media.name.as_deref()).unwrap_or("Image"), "src": media.src,
        "x": whole(area.x + (area.width - w) / 2.0), "y": whole(area.y + (area.height - h) / 2.0),
        "width": w, "height": h,
    }));
    // A clip (a screen recording) plays silently from when its part enters.
    if media.video {
        if media.duration > 0.0 {
            fields.put("mediaSourceDuration", media.duration);
        }
        fields.put("volume", 0.0);
    }
    if let Some(role) = role {
        fields.put("role", role);
    }
    let layer_type = if media.video {
        LayerType::Video
    } else {
        LayerType::Image
    };
    create_layer(layer_type, Value::Object(fields))
}

// ---- animations ---------------------------------------------------------------------------

/// One animation of a whole layer. `kind` is in, out, custom or counter.
pub fn animation(
    name: &str,
    kind: &str,
    start: f64,
    duration: f64,
    easing: Value,
    from: Value,
    to: Value,
) -> Object {
    object(json!({
        "name": name, "kind": kind, "start": round(start), "duration": round(duration),
        "easing": easing, "unit": "layer", "stagger": 0.0, "order": "forward",
        "from": from, "to": to,
    }))
}

/// How a layer enters; left-out choices follow from what the layer is.
#[derive(Debug, Clone, Copy)]
pub struct EntranceSpec<'a> {
    pub style: &'a str,
    pub start: f64,
    pub kind: Option<Kind>,
    /// Moves the point in the duration band, from -1 to 1.
    pub nudge: f64,
    /// The edge a bar grows from.
    pub anchor: Option<&'a str>,
    /// The curve it lands on: "enter", or "hero" for the scene's main picture.
    pub easing: &'a str,
}

/// An entrance, the extra animations it needs (named), and when it ends.
pub struct Entrance {
    pub animation: Object,
    pub also: Vec<(&'static str, Object)>,
    pub end: f64,
}

/// An entrance for `layer`. Styles: rise (words float up), letters, lines (each slides up out of
/// a mask), fade-up, fade-down, slide-left, slide-right, scale, wipe, fade, slam (drops in from
/// larger), pop (overshoots a little), type (letters appear in turn), grow-x and grow-y (a bar
/// filling up) and draw (an arc sweeping round). Reduced motion makes every style a short fade.
pub fn entrance(ctx: &Context, layer: &Object, spec: EntranceSpec) -> Entrance {
    let EntranceSpec { style, start, .. } = spec;
    let text = is_text(layer);
    let unit = match style {
        "letters" | "type" if text => "letters",
        "rise" if text => "words",
        "lines" if text => "lines",
        _ => "layer",
    };
    let units = units_of(layer, unit);
    let feel = &ctx.style.feel;
    let kind = spec.kind.unwrap_or_else(|| match style {
        "letters" | "type" => Kind::Letters,
        "rise" => Kind::Words,
        "lines" => Kind::Lines,
        _ if text => {
            let headline = matches!(layer.string("role"), "headline" | "hero")
                || layer.number("fontSize") >= type_floor(ctx.frame).headline;
            if headline { Kind::Headline } else { Kind::Text }
        }
        _ if layer.string("role") == "logo" => Kind::Logo,
        _ => size_kind(ctx, layer),
    });
    let length_for =
        |kind: Kind| duration_of(kind.band(), (feel.position + spec.nudge).clamp(0.0, 1.0));
    let soft = ctx.move_easing();
    if ctx.reduced {
        let kind = match kind {
            Kind::Headline => kind,
            _ if text => Kind::Text,
            Kind::Small => Kind::Medium,
            _ => kind,
        };
        let length = fit_band(ctx, layer, "layer", length_for(kind));
        let made = animation(
            "Fade in",
            "in",
            start,
            length,
            soft,
            json!({"opacity": 0.0}),
            json!({"opacity": 1.0}),
        );
        let end = round(start + made.number("duration"));
        return Entrance {
            animation: made,
            also: Vec::new(),
            end,
        };
    }
    let wanted = if style == "type" {
        duration_of("micro", 0.0)
    } else {
        length_for(kind)
    };
    let length = fit_band(ctx, layer, unit, wanted);
    let curve = json!(easing_of(spec.easing, feel.intensity));
    let scale = ctx.style.scale;
    let size = layer.number("fontSize");
    let (x, y) = (layer.number("x"), layer.number("y"));
    let lift = if text {
        whole((size * 0.45).min(60.0 * scale))
    } else {
        whole(36.0 * scale)
    };
    let into = |name: &str, easing: Value, from: Value, to: Value| {
        animation(name, "in", start, length, easing, from, to)
    };
    let mut made = match style {
        "rise" | "letters" | "lines" => {
            let (name, spread, most, drop) = match style {
                "letters" => ("Letters in", 0.42, 0.02, whole(size * 0.3)),
                "rise" => ("Words rise", 0.36, 0.044, lift),
                _ => (
                    "Lines up",
                    0.36,
                    0.1,
                    whole(size * layer.number("lineHeight")),
                ),
            };
            let mut made = into(
                name,
                curve,
                json!({"opacity": 0.0, "y": y + drop}),
                json!({"opacity": 1.0, "y": y}),
            );
            made.put(
                "unit",
                match style {
                    "letters" => "letters",
                    "rise" => "words",
                    _ => "lines",
                },
            );
            made.put("stagger", stagger_for(units, spread, most));
            if style == "lines" {
                made.put("textClip", true);
            }
            made
        }
        "slide-left" | "slide-right" => {
            let distance = whole((ctx.frame.width * 0.1).min(200.0 * scale));
            let side = if style == "slide-left" { 1.0 } else { -1.0 };
            into(
                "Slide in",
                curve,
                json!({"opacity": 0.0, "x": x + side * distance}),
                json!({"opacity": 1.0, "x": x}),
            )
        }
        "scale" => into(
            "Scale in",
            curve,
            json!({"opacity": 0.0, "scaleX": 0.9, "scaleY": 0.9}),
            json!({"opacity": 1.0, "scaleX": 1.0, "scaleY": 1.0}),
        ),
        "grow-x" | "grow-y" => {
            // It also fades in, so the 1 px bar it starts from is hidden until it starts.
            let (key, edge) = if style == "grow-x" {
                ("width", "left")
            } else {
                ("height", "bottom")
            };
            let mut made = into(
                "Grow",
                soft,
                json!({"opacity": 0.0, key: 1.0}),
                json!({"opacity": 1.0, key: layer.number(key)}),
            );
            made.put("anchor", spec.anchor.unwrap_or(edge));
            made
        }
        "slam" => {
            // Up to 18% larger, but never past the frame's edge.
            let grow = round(room_to_grow(ctx.frame, layer).clamp(1.0, 1.18));
            into(
                "Slam in",
                curve,
                json!({"opacity": 0.0, "scaleX": grow, "scaleY": grow}),
                json!({"opacity": 1.0, "scaleX": 1.0, "scaleY": 1.0}),
            )
        }
        "pop" => {
            // The fade and the overshooting scale are apart: a spring on opacity flickers.
            let fade = animation(
                "Fade in",
                "in",
                start,
                round(length * 0.6),
                soft,
                json!({"opacity": 0.0}),
                json!({"opacity": 1.0}),
            );
            let pop = animation(
                "Pop",
                "custom",
                start,
                length,
                json!([0.34, 1.45, 0.64, 1.0]),
                json!({"scaleX": 0.7, "scaleY": 0.7}),
                json!({"scaleX": 1.0, "scaleY": 1.0}),
            );
            return Entrance {
                animation: fade,
                also: vec![("pop", pop)],
                end: round(start + length),
            };
        }
        "type" => {
            let mut made = into(
                "Type on",
                soft,
                json!({"opacity": 0.0}),
                json!({"opacity": 1.0}),
            );
            made.put("unit", "letters");
            made.put("stagger", stagger_for(units, 1.1, 0.07));
            made
        }
        "fade-down" => into(
            "Fade down",
            curve,
            json!({"opacity": 0.0, "y": y - lift}),
            json!({"opacity": 1.0, "y": y}),
        ),
        "draw" => into("Draw", soft, json!({"sweep": 0.0}), json!({"sweep": 1.0})),
        "wipe" => into(
            "Wipe in",
            soft,
            json!({"reveal": {"direction": "right", "softness": 0.0, "progress": 0.0}}),
            json!({"reveal": {"direction": "right", "softness": 0.0, "progress": 1.0}}),
        ),
        "fade" => into(
            "Fade in",
            soft,
            json!({"opacity": 0.0}),
            json!({"opacity": 1.0}),
        ),
        _ => into(
            "Fade up",
            curve,
            json!({"opacity": 0.0, "y": y + lift}),
            json!({"opacity": 1.0, "y": y}),
        ),
    };
    let spread = made.number("stagger") * units.saturating_sub(1) as f64;
    let end = round(start + made.number("duration") + spread);
    let fade = if matches!(style, "grow-x" | "grow-y" | "slam") {
        None
    } else {
        split_fade(&mut made)
    };
    Entrance {
        animation: made,
        also: fade.map(|fade| ("fade", fade)).into_iter().collect(),
        end,
    }
}

/// A short linear fade under a longer move, taken out of a move that also fades: the layer is
/// seen early, then settles on the move's curve.
const FADE_IN: f64 = 0.2;

fn split_fade(made: &mut Object) -> Option<Object> {
    let from = made.get("from")?.as_object()?;
    if from.get("opacity")?.as_f64()? != 0.0 || from.len() < 2 || made.number("duration") <= FADE_IN
    {
        return None;
    }
    for side in ["from", "to"] {
        made.get_mut(side)?.as_object_mut()?.remove("opacity");
    }
    let mut fade = animation(
        "Fade in",
        "in",
        made.number("start"),
        FADE_IN,
        json!("linear"),
        json!({"opacity": 0.0}),
        json!({"opacity": 1.0}),
    );
    fade.put("unit", made.string("unit"));
    fade.put("stagger", made.number("stagger"));
    Some(fade)
}

/// How much larger a layer can get about its center and stay in the frame.
fn room_to_grow(frame: Frame, layer: &Object) -> f64 {
    let (width, height) = (layer.number("width"), layer.number("height"));
    let cx = layer.number("x") + width / 2.0;
    let cy = layer.number("y") + height / 2.0;
    let across = cx.min(frame.width - cx) / (width / 2.0).max(1.0);
    let down = cy.min(frame.height - cy) / (height / 2.0).max(1.0);
    across.min(down) * 0.99
}

/// An exit that ends at `end`, after an entrance of `length` seconds; `fade`: in place.
pub(crate) fn exit_for(ctx: &Context, layer: &Object, length: f64, end: f64, fade: bool) -> Object {
    let duration = exit_length(ctx, layer, length);
    let start = round(end - duration);
    let easing = ctx.move_easing();
    if fade || ctx.reduced || (!is_text(layer) && layer.string("role") == "decor") {
        return animation(
            "Fade out",
            "out",
            start,
            duration,
            easing,
            json!({"opacity": 1.0}),
            json!({"opacity": 0.0}),
        );
    }
    let size = layer
        .get("fontSize")
        .and_then(Value::as_f64)
        .unwrap_or(40.0);
    let shift = whole((size * 0.25).min(24.0) * ctx.style.scale);
    let y = layer.number("y");
    animation(
        "Leave",
        "out",
        start,
        duration,
        easing,
        json!({"opacity": 1.0, "y": y}),
        json!({"opacity": 0.0, "y": y - shift}),
    )
}

fn units_of(layer: &Object, unit: &str) -> usize {
    let text = layer.string("text");
    let count = match unit {
        "words" => text.split_whitespace().count(),
        "letters" => text.chars().count(),
        "lines" => layer.number("lines") as usize,
        _ => 1,
    };
    count.max(1)
}
