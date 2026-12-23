//! Runs a recipe: one call that makes a few layers with their timing, roles and checks. A
//! recipe's `build` says what to draw and in what order things enter; this file names the
//! layers, times the entrances and exits, checks there is time to read every text, and saves the
//! settings on the main layer so it can be made again.
//!
//! The main layer's ID is the recipe's `id`, the others are `id-<part>`. Animation IDs are
//! `<layer>.in`, `<layer>.out` and `<layer>.<name>`.
use super::build::{
    Context, EntranceSpec, Kind, Logo, Media, Seeded, entrance, exit_for, exit_length, is_text,
    read_seconds,
};
use super::hold::{Edges, Hold, ScreenRoom, hold_motion, screen_push};
use super::style::{Frame, Style};
use super::values::{Fields, Object, length_of, object, round, whole};
use crate::BlocksError;
use crate::formats::{RectBox, recommended_hold, slot_box};
use kino_text::FontRegistry;
use serde_json::{Value, json};
use std::collections::BTreeMap;

// Time after a text is fully in before its exit may start, on top of its reading time.
const READ_MARGIN: f64 = 0.15;

/// What a copy field holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyKind {
    /// A text of at most this many characters.
    Text(usize),
    Number,
    /// `least` to `most` texts of at most `length` characters (or entries with a label).
    Texts {
        least: usize,
        most: usize,
        length: usize,
        of: &'static str,
    },
    /// `least` to `most` numbers.
    Numbers {
        least: usize,
        most: usize,
    },
    /// A field kino no longer draws: accepted, left out, and named in the receipt.
    Retired(&'static str),
}

/// One field of a recipe's copy.
#[derive(Debug, Clone, Copy)]
pub struct CopyField {
    pub key: &'static str,
    pub kind: CopyKind,
    pub required: bool,
    pub about: &'static str,
}

impl CopyField {
    pub const fn text(key: &'static str, most: usize, about: &'static str) -> Self {
        Self {
            key,
            kind: CopyKind::Text(most),
            required: false,
            about,
        }
    }
    pub const fn number(key: &'static str, about: &'static str) -> Self {
        Self {
            key,
            kind: CopyKind::Number,
            required: false,
            about,
        }
    }
    pub const fn texts(
        key: &'static str,
        least: usize,
        most: usize,
        length: usize,
        about: &'static str,
    ) -> Self {
        let kind = CopyKind::Texts {
            least,
            most,
            length,
            of: "texts",
        };
        Self {
            key,
            kind,
            required: false,
            about,
        }
    }
    pub const fn retired(key: &'static str, note: &'static str) -> Self {
        Self {
            key,
            kind: CopyKind::Retired(note),
            required: false,
            about: "",
        }
    }
    pub const fn required(self) -> Self {
        Self {
            required: true,
            ..self
        }
    }
    fn is_retired(&self) -> bool {
        matches!(self.kind, CopyKind::Retired(_))
    }
}

/// Where a recipe goes when no slot is given, by the frame's shape.
#[derive(Debug, Clone, Copy)]
pub struct Slots {
    pub landscape: &'static str,
    pub portrait: &'static str,
    pub square: &'static str,
}

/// Whether a recipe takes an uploaded picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaUse {
    None,
    Optional,
    Required,
}

/// A recipe: what it is called, what it needs, and how it is built.
pub struct Definition {
    pub name: &'static str,
    pub group: &'static str,
    pub about: &'static str,
    pub copy: &'static [CopyField],
    pub media: MediaUse,
    pub slots: Slots,
    /// Marks a place in the picture, so it gets no hold motion.
    pub still: bool,
    pub build: fn(&mut Context, &Given) -> Result<Built, BlocksError>,
}

/// What a recipe is built from.
pub struct Given<'a> {
    pub copy: Object,
    pub area: RectBox,
    pub media: Vec<Media>,
    pub settings: &'a Object,
}

impl Given<'_> {
    /// A text of the copy, or None.
    pub fn text(&self, key: &str) -> Option<&str> {
        self.copy.get(key).and_then(Value::as_str)
    }
    pub fn number(&self, key: &str) -> Option<f64> {
        self.copy.get(key).and_then(Value::as_f64)
    }
    /// The entries of a list of the copy.
    pub fn list(&self, key: &str) -> &[Value] {
        let list = self.copy.get(key).and_then(Value::as_array);
        list.map_or(&[], Vec::as_slice)
    }
    /// The texts of a list of the copy.
    pub fn texts(&self, key: &str) -> Vec<&str> {
        self.list(key).iter().filter_map(Value::as_str).collect()
    }
    /// `area` with this share of its height.
    pub fn top(&self, share: f64) -> RectBox {
        RectBox {
            height: self.area.height * share,
            ..self.area
        }
    }
}

/// When and how a part enters. It starts `gap` seconds after another part has landed (`after`),
/// or after another part starts (`with`), or `at` seconds into the recipe. "" is the main part.
#[derive(Debug, Clone, Default)]
pub struct Enter {
    pub style: String,
    pub at: f64,
    pub after: Option<String>,
    pub with: Option<String>,
    pub gap: f64,
    pub kind: Option<Kind>,
    pub nudge: Option<f64>,
    pub anchor: Option<&'static str>,
    /// Lands on the curve of the scene's main picture.
    pub hero: bool,
}

impl Enter {
    pub fn at(style: &str, at: f64) -> Self {
        Self {
            style: style.to_string(),
            at,
            ..Self::default()
        }
    }
    pub fn after(style: &str, part: &str, gap: f64) -> Self {
        Self {
            style: style.to_string(),
            after: Some(part.to_string()),
            gap,
            ..Self::default()
        }
    }
    pub fn with(style: &str, part: &str, gap: f64) -> Self {
        Self {
            style: style.to_string(),
            with: Some(part.to_string()),
            gap,
            ..Self::default()
        }
    }
    pub fn kind(self, kind: Kind) -> Self {
        Self {
            kind: Some(kind),
            ..self
        }
    }
    pub fn hero(self) -> Self {
        Self { hero: true, ..self }
    }
    pub fn nudge(self, nudge: f64) -> Self {
        Self {
            nudge: Some(nudge),
            ..self
        }
    }
    pub fn anchor(self, anchor: &'static str) -> Self {
        Self {
            anchor: Some(anchor),
            ..self
        }
    }
}

/// How a part leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Leave {
    #[default]
    Usual,
    /// Fades out in place.
    Fade,
    /// Stays.
    Never,
}

/// Where a screenshot may grow.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Room {
    #[default]
    Free,
    /// On the recipe's card (its main part).
    Card,
    Within(Edges),
}

/// A screenshot that pushes into a region: [x, y, width, height] in percent.
#[derive(Debug, Clone, Copy, Default)]
pub struct Screen {
    /// The picture's busiest part, when known.
    pub busy: Option<[f64; 4]>,
    /// The part's own push point, before anything the settings say.
    pub focus: Option<[f64; 4]>,
    pub room: Room,
}

/// One layer of a recipe, lowest first. The main part has no name ("").
pub struct Part {
    pub name: String,
    pub layer: Object,
    pub enter: Enter,
    pub leave: Leave,
    /// Goes inside the main part (a group) and leaves with it.
    pub child: bool,
    /// Stays out of the group's drift.
    pub still: bool,
    pub screen: Option<Screen>,
}

impl Part {
    pub fn new(name: impl Into<String>, layer: Object, enter: Enter) -> Self {
        Self {
            name: name.into(),
            layer,
            enter,
            leave: Leave::Usual,
            child: false,
            still: false,
            screen: None,
        }
    }
    pub fn leave(self, leave: Leave) -> Self {
        Self { leave, ..self }
    }
    pub fn child(self) -> Self {
        Self {
            child: true,
            ..self
        }
    }
    pub fn still(self) -> Self {
        Self {
            still: true,
            ..self
        }
    }
    pub fn screen(self, screen: Screen) -> Self {
        Self {
            screen: Some(screen),
            ..self
        }
    }
}

/// An animation a recipe adds to one of its parts (a counter, a pulse).
pub struct Extra {
    pub part: String,
    pub name: &'static str,
    pub after: Option<String>,
    pub with: Option<String>,
    pub gap: f64,
    /// The part whose entrance gives its length and easing.
    pub follow: Option<String>,
    pub animation: Object,
}

/// A fact `check` holds the recipe to.
pub enum Promise {
    /// This part has landed this many seconds after it should have.
    VisibleBy {
        part: String,
        slack: f64,
    },
    InsideFrame {
        part: String,
    },
    /// `part` enters before `other`.
    Before {
        part: String,
        other: String,
    },
}

impl Promise {
    pub fn visible_by(part: impl Into<String>) -> Self {
        Self::VisibleBy {
            part: part.into(),
            slack: 0.1,
        }
    }
    pub fn inside_frame(part: impl Into<String>) -> Self {
        Self::InsideFrame { part: part.into() }
    }
    /// The main part enters before `other`.
    pub fn main_before(other: impl Into<String>) -> Self {
        Self::Before {
            part: String::new(),
            other: other.into(),
        }
    }
    /// The main part lands on time and stays in the frame.
    pub fn usual() -> Vec<Self> {
        vec![Self::visible_by(""), Self::inside_frame("")]
    }
}

impl Extra {
    /// An animation that starts with part `with` and takes its length and easing.
    pub fn riding(part: &str, name: &'static str, with: &str, animation: Object) -> Self {
        Self {
            follow: Some(with.to_string()),
            ..Self::with(part, name, with, animation)
        }
    }
    /// An animation that starts with part `with`.
    pub fn with(part: &str, name: &'static str, with: &str, animation: Object) -> Self {
        Self {
            part: part.to_string(),
            name,
            after: None,
            with: Some(with.to_string()),
            gap: 0.0,
            follow: None,
            animation,
        }
    }
}

/// What a recipe's `build` gives the runner.
#[derive(Default)]
pub struct Built {
    pub parts: Vec<Part>,
    pub extras: Vec<Extra>,
    pub promises: Vec<Promise>,
    /// Seconds it stays on top of its reading time.
    pub hold: f64,
}

/// The recipe's slot when none is given.
pub(crate) fn default_slot(definition: &Definition, frame: Frame) -> &'static str {
    let slots = definition.slots;
    if frame.portrait() {
        slots.portrait
    } else if frame.height >= frame.width {
        slots.square
    } else {
        slots.landscape
    }
}

/// The box of a slot: a name or cells ("C2:E3"), or {x, y, width, height} in pixels.
pub(crate) fn slot_area(frame: Frame, slot: &Value) -> Result<RectBox, BlocksError> {
    let Some(given) = slot.as_object() else {
        let text = slot.as_str().unwrap_or_default();
        return slot_box(frame.width, frame.height, text, 0.0);
    };
    let side = |key: &str| given.get(key).and_then(Value::as_f64);
    match (side("x"), side("y"), side("width"), side("height")) {
        (Some(x), Some(y), Some(width), Some(height)) if width > 0.0 && height > 0.0 => {
            Ok(RectBox::new(x, y, width, height))
        }
        _ => Err(BlocksError::Recipe(
            "A slot in pixels is {x, y, width, height} with a positive width and height.".into(),
        )),
    }
}

fn refuse<T>(message: String) -> Result<T, BlocksError> {
    Err(BlocksError::Recipe(message))
}

/// Reads `copy` (a text, a list or an object) into the recipe's fields, checking what it needs.
pub(crate) fn read_copy(
    definition: &Definition,
    copy: Option<&Value>,
) -> Result<Object, BlocksError> {
    let name = definition.name;
    let fields = definition.copy;
    let first = fields.first().map_or("text", |field| field.key);
    let mut value = match copy {
        Some(Value::Object(map)) => map.clone(),
        None | Some(Value::Null) => Object::new(),
        Some(other) => object(json!({ first: other })),
    };
    for key in value.keys() {
        if !fields.iter().any(|field| field.key == key) {
            let keys: Vec<&str> = fields.iter().map(|field| field.key).collect();
            let known = if keys.is_empty() {
                "none".to_string()
            } else {
                keys.join(", ")
            };
            return refuse(format!(
                "{name} has no copy field \"{key}\". Its fields: {known}."
            ));
        }
    }
    for field in fields {
        let key = field.key;
        let entry = match value.get(key) {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) if text.is_empty() => None,
            Some(entry) => Some(entry),
        };
        let Some(entry) = entry else {
            if field.required {
                return refuse(format!("{name} needs copy.{key} ({}).", field.about));
            }
            value.remove(key);
            continue;
        };
        let count = entry.as_array().map(Vec::len);
        match field.kind {
            CopyKind::Retired(_) => {}
            CopyKind::Text(most) => {
                if entry.as_str().is_none_or(|text| length_of(text) > most) {
                    return refuse(format!(
                        "{name} copy.{key} must be text of at most {most} characters."
                    ));
                }
            }
            CopyKind::Number => {
                if !entry.is_number() {
                    return refuse(format!("{name} copy.{key} must be a number."));
                }
            }
            CopyKind::Numbers { least, most } => {
                if count.is_none_or(|count| count < least || count > most) {
                    return refuse(format!(
                        "{name} copy.{key} must be a list of {least} to {most} numbers."
                    ));
                }
                if let Some(index) = entry
                    .as_array()
                    .and_then(|list| list.iter().position(|item| !item.is_number()))
                {
                    return refuse(format!("{name} copy.{key}[{index}] must be a number."));
                }
            }
            CopyKind::Texts {
                least,
                most,
                length,
                of,
            } => {
                if count.is_none_or(|count| count < least || count > most) {
                    return refuse(format!(
                        "{name} copy.{key} must be a list of {least} to {most} {of}."
                    ));
                }
                let good = |item: &Value| {
                    let text = item.get("label").unwrap_or(item).as_str();
                    text.is_some_and(|text| !text.trim().is_empty() && length_of(text) <= length)
                };
                if !entry.as_array().is_some_and(|list| list.iter().all(good)) {
                    return refuse(format!(
                        "{name} copy.{key}: each entry must be text of 1 to {length} characters."
                    ));
                }
            }
        }
    }
    Ok(value)
}

/// `copy` (or a beat) without the fields this recipe no longer draws.
pub(crate) fn without_retired(definition: &Definition, copy: &Object) -> Object {
    let retired = |key: &str| {
        definition
            .copy
            .iter()
            .any(|field| field.key == key && field.is_retired())
    };
    copy.iter()
        .filter(|(key, _)| !retired(key))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

/// Settings a recipe may take besides its copy.
pub const SETTING_KEYS: [&str; 11] = [
    "media",
    "slot",
    "seed",
    "align",
    "enter",
    "uppercase",
    "hero",
    "box",
    "color",
    "corner",
    "region",
];
// Choices only some recipes offer: giving one to a recipe without it is refused, never ignored.
const CHOICE_KEYS: [&str; 8] = [
    "align",
    "enter",
    "uppercase",
    "hero",
    "box",
    "color",
    "corner",
    "region",
];

/// Four numbers of a list.
pub(crate) fn four_numbers(value: &Value) -> Option<[f64; 4]> {
    let list = value.as_array()?;
    let numbers: Vec<f64> = list.iter().filter_map(Value::as_f64).collect();
    if list.len() == 4 {
        numbers.try_into().ok()
    } else {
        None
    }
}

fn is_color(text: &str) -> bool {
    if let Some(hex) = text.strip_prefix('#') {
        return matches!(hex.len(), 6 | 8) && hex.chars().all(|digit| digit.is_ascii_hexdigit());
    }
    text.len() <= 16
        && text.starts_with(|letter: char| letter.is_ascii_alphabetic())
        && text.chars().all(|letter| letter.is_ascii_alphanumeric())
}

/// The recipe settings in an op or a beat: `copy` plus any copy field given on its own (text,
/// sub, ...), and the settings of `SETTING_KEYS`.
pub fn settings_from(definition: &Definition, raw: &Object) -> Result<Object, BlocksError> {
    let given = |key: &str| raw.get(key).filter(|value| !value.is_null());
    let mut copy = given("copy").cloned();
    let loose: Vec<(&str, &Value)> = definition
        .copy
        .iter()
        .filter_map(|field| Some((field.key, given(field.key)?)))
        .collect();
    if !loose.is_empty() {
        let first = definition.copy.first().map_or("text", |field| field.key);
        let mut base = match copy {
            Some(Value::Object(map)) => map,
            Some(other) => object(json!({ first: other })),
            None => Object::new(),
        };
        for (key, value) in loose {
            base.put(key, value.clone());
        }
        copy = Some(Value::Object(base));
    }
    let mut settings = Object::new();
    if copy.is_some() {
        settings.put("copy", read_copy(definition, copy.as_ref())?);
    }
    for key in SETTING_KEYS {
        if let Some(value) = given(key) {
            settings.put(key, value.clone());
        }
    }
    let wrong = |key: &str, good: &dyn Fn(&Value) -> bool| {
        settings.get(key).is_some_and(|value| !good(value))
    };
    let positive = |[_, _, w, h]: [f64; 4]| w > 0.0 && h > 0.0;
    let problem = if wrong("align", &|value| {
        matches!(value.as_str(), Some("left" | "center" | "right"))
    }) {
        "align is left, center or right."
    } else if wrong("enter", &Value::is_string) {
        "enter is the name of an entrance style."
    } else if wrong("uppercase", &Value::is_boolean) {
        "uppercase is true or false."
    } else if wrong("hero", &Value::is_boolean) {
        "hero is true or false."
    } else if wrong("seed", &|value| {
        let seed = value.as_f64().unwrap_or(0.0);
        seed.fract() == 0.0 && (1.0..=1e6).contains(&seed)
    }) {
        "seed is a whole number from 1 to 1000000."
    } else if wrong("box", &|value| four_numbers(value).is_some_and(positive)) {
        "box is [x, y, width, height] in frame pixels, such as [640, 300, 420, 360]."
    } else if wrong("color", &|value| value.as_str().is_some_and(is_color)) {
        "color is a hex color (\"#ff4f9a\") or a look color (accent, accent2, text)."
    } else if wrong("corner", &|value| {
        (4.0..=400.0).contains(&value.as_f64().unwrap_or(0.0))
    }) {
        "corner is the bracket length in pixels, 4 to 400."
    } else if wrong("region", &|value| {
        value == &Value::Bool(false)
            || four_numbers(value).is_some_and(|region| {
                positive(region) && region.iter().all(|side| (0.0..=100.0).contains(side))
            })
    }) {
        "region is [x, y, w, h] in % of the picture (look {mode:\"source\"} shows a % grid), or false to keep the screen still."
    } else if wrong("media", &|value| media_names(value).is_some()) {
        "media is an uploaded picture's ID or name (or a list of them)."
    } else {
        return Ok(settings);
    };
    refuse(problem.to_string())
}

// The media a setting names: one, or a list of them.
fn media_names(value: &Value) -> Option<Vec<&str>> {
    let name = |value: &'_ Value| value.as_str().is_some_and(|text| !text.is_empty());
    match value {
        Value::Array(list) if list.iter().all(name) => {
            Some(list.iter().filter_map(Value::as_str).collect())
        }
        value if name(value) => value.as_str().map(|text| vec![text]),
        _ => None,
    }
}

/// Finds an uploaded picture by its ID or name.
pub type FindMedia<'a> = dyn Fn(&str) -> Result<Media, BlocksError> + 'a;

/// How a recipe is run.
pub struct RunOptions<'a> {
    /// The main layer's ID.
    pub id: &'a str,
    /// What `settings_from` read.
    pub settings: &'a Object,
    pub style: &'a Style,
    pub fonts: &'a FontRegistry,
    /// Seconds the recipe starts.
    pub start: f64,
    /// Seconds it must be gone by; None to stay to the end of the scene.
    pub end: Option<f64>,
    /// Seconds the scene ends, for a recipe that stays.
    pub hold_until: Option<f64>,
    pub media: &'a FindMedia<'a>,
    pub logo: Option<Logo>,
    pub reduced: bool,
    /// The main layer's role, when not the recipe's own.
    pub role: Option<&'a str>,
    /// False to keep the layers at `end` (a transition takes them away).
    pub exits: bool,
}

/// What a recipe made. `needs` is the beat, in seconds, that leaves every text its recommended
/// time; `least` the shortest that leaves its reading time; `staying` the same for a recipe that
/// never leaves.
#[derive(Debug, Clone)]
pub struct Made {
    pub layers: Vec<Object>,
    pub assertions: Vec<Value>,
    pub ready_by: f64,
    pub needs: f64,
    pub least: f64,
    pub staying: f64,
    /// When each layer has landed.
    pub ends: BTreeMap<String, f64>,
    pub notes: Vec<String>,
}

// A small number from a name, so two recipes with one seed differ.
fn hash_name(name: &str) -> f64 {
    let hash = name.chars().fold(0u32, |hash, letter| {
        hash.wrapping_mul(31).wrapping_add(letter as u32)
    });
    f64::from(hash % 997)
}

// Parts that say no nudge get one by their place in the list, so a recipe's layers do not all
// share one duration.
fn nudge_of(index: usize) -> f64 {
    round(((index as f64 * 0.618034) % 1.0) * 0.5 - 0.2)
}

/// A part once its entrance is timed.
struct Placed {
    id: String,
    layer: Object,
    part: Part,
    animations: Vec<Object>,
    start: f64,
    end: f64,
    /// The entrance's own length and easing, for the extras that follow it.
    enters: (f64, Value),
    /// The length of its longest entrance animation.
    length: f64,
}

/// Makes a recipe's layers.
pub fn run(definition: &Definition, options: &RunOptions) -> Result<Made, BlocksError> {
    let name = definition.name;
    let settings = options.settings;
    let seed = settings.get("seed").and_then(Value::as_f64).unwrap_or(1.0);
    let frame = options.style.frame;
    let mut ctx = Context {
        recipe: name,
        style: options.style,
        frame,
        fonts: options.fonts,
        reduced: options.reduced,
        logo: options.logo.clone(),
        rng: Seeded::new(seed * 1009.0 + hash_name(name)),
        used: Default::default(),
    };
    let given = read_copy(definition, settings.get("copy"))?;
    let notes = definition
        .copy
        .iter()
        .filter_map(|field| match field.kind {
            CopyKind::Retired(note) if given.contains_key(field.key) => Some(note.to_string()),
            _ => None,
        })
        .collect();
    let copy = without_retired(definition, &given);
    let names = settings
        .get("media")
        .and_then(media_names)
        .unwrap_or_default();
    if definition.media == MediaUse::Required && names.is_empty() {
        return refuse(format!(
            "{name} needs media: an uploaded image's ID or name (library {{topic:\"media\"}} lists them)."
        ));
    }
    let media = names
        .into_iter()
        .map(options.media)
        .collect::<Result<Vec<_>, _>>()?;
    let slot = settings.get("slot").cloned();
    let slot = slot.unwrap_or_else(|| json!(default_slot(definition, frame)));
    let built = (definition.build)(
        &mut ctx,
        &Given {
            copy: copy.clone(),
            area: slot_area(frame, &slot)?,
            media,
            settings,
        },
    )?;
    for key in CHOICE_KEYS {
        if settings.contains_key(key) && !ctx.used.contains(key) {
            return refuse(format!("{name} has no {key} choice; leave {key} out."));
        }
    }

    let id_of = |part: &str| {
        if part.is_empty() {
            options.id.to_string()
        } else {
            format!("{}-{part}", options.id)
        }
    };
    let mut placed = enter_parts(&ctx, built.parts, options.start, &id_of)?;
    add_extras(&ctx, &mut placed, built.extras, options.start);

    // Time on screen: every text needs its reading time and, except logos and captions, the
    // recommended hold for its word count. `least` leaves only the reading time.
    let mut ready_by = options.start;
    let (mut needs, mut least, mut staying) = (0f64, 0f64, 0f64);
    for item in &placed {
        ready_by = ready_by.max(item.end);
        // A part inside the recipe's group leaves with the group.
        let leaver = if item.part.child {
            find(&placed, "").unwrap_or(item)
        } else {
            item
        };
        let leaving = if leaver.part.leave == Leave::Never {
            0.0
        } else {
            exit_length(&ctx, &leaver.layer, leaver.length)
        };
        let role = item.layer.string("role");
        let text = item.layer.string("text");
        let reading = is_text(&item.layer) && role != "decor";
        let read = if reading {
            read_seconds(text) + READ_MARGIN
        } else {
            0.4
        };
        let held = if reading && !matches!(role, "logo" | "caption" | "label") {
            recommended_hold(text)
        } else {
            0.0
        };
        let landed = item.end - options.start + built.hold;
        needs = needs.max(landed + read.max(held) + leaving);
        least = least.max(landed + read + leaving);
        staying = staying.max(landed + read);
    }
    let (needs, least, staying) = (round(needs), round(least), round(staying));

    if let Some(end) = options.end.filter(|_| options.exits) {
        if end - options.start < least - 1e-6 {
            return Err(BlocksError::BeatTooShort {
                message: format!(
                    "{name} needs {least} s to enter, be read and leave, but its beat gives {} s. Make the beat at least {} s, or shorten the copy.",
                    round(end - options.start),
                    (least * 10.0).ceil() / 10.0
                ),
                needs: least,
            });
        }
        for item in &mut placed {
            if item.part.leave == Leave::Never || item.part.child {
                continue;
            }
            let fade = item.part.leave == Leave::Fade;
            let mut exit = exit_for(&ctx, &item.layer, item.length, end, fade);
            exit.put("id", format!("{}.out", item.id));
            item.animations.push(exit);
        }
    }

    hold_parts(
        definition,
        options,
        &mut placed,
        ready_by,
        seed * 31.0 + hash_name(name),
    );

    let note = format!("recipe {name}");
    let assertions = built
        .promises
        .iter()
        .map(|promise| match promise {
            Promise::VisibleBy { part, slack } => {
                let end = find(&placed, part).map_or(0.0, |item| item.end);
                json!({"type": "visible_by", "target": id_of(part), "time": round(end + slack), "note": note})
            }
            Promise::InsideFrame { part } => {
                json!({"type": "inside_frame", "target": id_of(part), "note": note})
            }
            Promise::Before { part, other } => {
                json!({"type": "before", "target": id_of(part), "other": id_of(other), "note": note})
            }
        })
        .collect();

    nest_children(&mut placed);

    let main = placed
        .iter()
        .position(|item| item.part.name.is_empty())
        .unwrap_or(0);
    if let Some(item) = placed.get_mut(main) {
        if let Some(role) = options.role {
            item.layer.put("role", role);
        }
        let mut saved = settings.clone();
        if saved.contains_key("copy") {
            saved.put("copy", copy);
        }
        if let Some(Value::Object(recipe)) = item.layer.get_mut("recipe") {
            recipe.put("settings", saved);
        }
    }
    let ends = placed
        .iter()
        .map(|item| (item.id.clone(), item.end))
        .collect();
    let layers = placed
        .into_iter()
        .map(|mut item| {
            let animations: Vec<Value> = item.animations.into_iter().map(Value::Object).collect();
            item.layer.put("animations", animations);
            item.layer
        })
        .collect();
    Ok(Made {
        layers,
        assertions,
        ready_by: round(ready_by),
        needs,
        least,
        staying,
        ends,
        notes,
    })
}

fn find<'a>(placed: &'a [Placed], name: &str) -> Option<&'a Placed> {
    placed.iter().find(|item| item.part.name == name)
}

// Times each part's entrance, in the order the recipe lists them.
fn enter_parts(
    ctx: &Context,
    parts: Vec<Part>,
    start: f64,
    id_of: &dyn Fn(&str) -> String,
) -> Result<Vec<Placed>, BlocksError> {
    let mut placed: Vec<Placed> = Vec::with_capacity(parts.len());
    for (index, mut part) in parts.into_iter().enumerate() {
        let enter = &part.enter;
        let earlier = |name: &str| {
            find(&placed, name).ok_or_else(|| {
                ctx.error(format!(
                    "{}: part {} starts after {name}, which comes later.",
                    ctx.recipe, part.name
                ))
            })
        };
        let mut at = start + enter.at;
        if let Some(name) = &enter.after {
            at = earlier(name)?.end + enter.gap;
        }
        if let Some(name) = &enter.with {
            at = earlier(name)?.start + enter.gap;
        }
        let at = round(at.max(0.0));
        let id = id_of(&part.name);
        let mut layer = std::mem::take(&mut part.layer);
        layer.put("id", id.as_str());
        if layer.string("type") == "video" {
            layer.put("mediaStart", at);
        }
        let made = entrance(
            ctx,
            &layer,
            EntranceSpec {
                style: &enter.style,
                start: at,
                kind: enter.kind,
                nudge: enter.nudge.unwrap_or_else(|| nudge_of(index)),
                anchor: enter.anchor,
                easing: if enter.hero { "hero" } else { "enter" },
            },
        );
        layer.remove("lines");
        let mut origin = object(json!({"name": ctx.recipe, "instance": id_of("")}));
        if !part.name.is_empty() {
            origin.put("part", part.name.as_str());
        }
        layer.put("recipe", origin);
        let own = made.animation.number("duration");
        let length = made
            .also
            .iter()
            .fold(own, |most, (_, also)| most.max(also.number("duration")));
        let easing = made.animation.get("easing").cloned().unwrap_or_default();
        let animations = std::iter::once(("in", made.animation))
            .chain(made.also)
            .map(|(key, mut animation)| {
                animation.put("id", format!("{id}.{key}"));
                animation
            })
            .collect();
        placed.push(Placed {
            id,
            layer,
            animations,
            start: at,
            end: made.end,
            enters: (own, easing),
            length,
            part,
        });
    }
    Ok(placed)
}

// Adds the recipe's own animations (a counter, a pulse), timed from its parts' entrances.
fn add_extras(ctx: &Context, placed: &mut [Placed], extras: Vec<Extra>, start: f64) {
    for extra in extras {
        let Some(target) = placed.iter().position(|item| item.part.name == extra.part) else {
            continue;
        };
        let moves = ["from", "to"].iter().any(|side| {
            let side = extra.animation.get(*side).and_then(Value::as_object);
            side.is_some_and(|side| side.keys().any(|key| key != "opacity"))
        });
        // Under reduced motion only the counters and fades stay.
        if ctx.reduced && extra.animation.string("kind") != "counter" && moves {
            continue;
        }
        let of = |name: &Option<String>| name.as_ref().and_then(|name| find(placed, name));
        let base = match (of(&extra.with), of(&extra.after)) {
            (Some(with), _) => with.start,
            (None, Some(after)) => after.end,
            (None, None) => start,
        };
        let mut animation = extra.animation;
        if let Some(lead) = of(&extra.follow) {
            let (duration, easing) = lead.enters.clone();
            animation.put("duration", duration);
            animation.put("easing", easing);
        }
        let item = &mut placed[target];
        animation.put("id", format!("{}.{}", item.id, extra.name));
        let at = round(base + extra.gap);
        animation.put("start", at);
        item.end = item.end.max(round(at + animation.number("duration")));
        item.animations.push(animation);
    }
}

// The hold: once every part has landed, the group moves slowly until it leaves (or to the end of
// the scene), and each exit starts from where the hold left its layer.
fn hold_parts(
    definition: &Definition,
    options: &RunOptions,
    placed: &mut [Placed],
    ready_by: f64,
    seed: f64,
) {
    let frame = options.style.frame;
    let reduced = options.reduced;
    let first_exit = placed
        .iter()
        .flat_map(|item| &item.animations)
        .filter(|animation| animation.string("kind") == "out")
        .map(|animation| animation.number("start"))
        .reduce(f64::min);
    let until = match (first_exit, options.end) {
        (Some(start), _) => start,
        (None, None) => match options.hold_until {
            Some(until) => until,
            None => return,
        },
        _ => return,
    };
    let mut holds: Vec<Option<Hold>> = placed.iter().map(|_| None).collect();
    // A recipe that marks a place in the picture keeps still: a drift would slide it off.
    if !definition.still {
        let moving: Vec<usize> = (0..placed.len())
            .filter(|index| !placed[*index].part.still)
            .collect();
        let layers: Vec<&Object> = moving.iter().map(|index| &placed[*index].layer).collect();
        let made = hold_motion(&layers, frame, ready_by, until, seed, reduced);
        for (index, hold) in moving.into_iter().zip(made) {
            holds[index] = Some(hold);
        }
    }
    // A screenshot pushes into its region instead. region: false keeps the group's hold.
    let region = options.settings.get("region");
    if region != Some(&Value::Bool(false)) {
        let asked = region.and_then(four_numbers);
        let keep: Vec<Edges> = placed
            .iter()
            .filter(|item| is_text(&item.layer))
            .map(|item| Edges::of(&item.layer))
            .collect();
        let card = placed.iter().position(|item| item.part.name.is_empty());
        for index in 0..placed.len() {
            let item = &placed[index];
            let Some(screen) = item.part.screen else {
                continue;
            };
            let region = screen
                .focus
                .or(asked)
                .or(screen.busy)
                .unwrap_or([30.0, 30.0, 40.0, 40.0]);
            let card = card.filter(|_| screen.room == Room::Card);
            let card_hold = card.and_then(|card| holds[card].clone());
            let mut limits = ScreenRoom {
                keep: keep.clone(),
                ..Default::default()
            };
            match (screen.room, card) {
                (Room::Within(edges), _) => limits.room = Some(edges),
                (Room::Card, Some(card)) => {
                    // The card's box where its own hold ends, less a rim.
                    limits.room = Some(card_room(&placed[card].layer, card_hold.as_ref(), frame));
                    limits.shift = holds[index]
                        .as_ref()
                        .map_or((0.0, 0.0), |own| (own.dx, own.dy));
                }
                _ => {}
            }
            // A full-frame shot pushes from when it has landed, so it never sits still.
            let from = if item.part.still { item.end } else { ready_by } + 0.1;
            let push = screen_push(&item.layer, region, from, until, &limits, reduced);
            if let Some(mut push) = push {
                // On a card it eases as the card does, so the two move together.
                if let Some(easing) =
                    card_hold.and_then(|hold| hold.animation.get("easing").cloned())
                {
                    push.animation.put("easing", easing);
                }
                holds[index] = Some(push);
            }
        }
    }
    for (item, hold) in placed.iter_mut().zip(holds) {
        let Some(mut hold) = hold else { continue };
        let exit = item
            .animations
            .iter_mut()
            .find(|animation| animation.string("kind") == "out");
        if let Some(exit) = exit {
            for side in ["from", "to"] {
                let Some(Value::Object(side)) = exit.get_mut(side) else {
                    continue;
                };
                change(side, "x", |x| x + hold.dx);
                change(side, "y", |y| y + hold.dy);
                // A pushed screen leaves from its pushed size, not with a jump back.
                if let Some(scale) = hold.scale {
                    change(side, "scaleX", |value| value * scale);
                    change(side, "scaleY", |value| value * scale);
                }
            }
        }
        hold.animation.put("id", format!("{}.hold", item.id));
        item.animations.push(hold.animation);
    }
}

fn card_room(card: &Object, hold: Option<&Hold>, frame: Frame) -> Edges {
    let scale = hold.map_or(1.0, |hold| {
        let side = |side: &str| {
            let side = hold.animation.get(side).and_then(Value::as_object);
            side.map_or(1.0, |side| side.number("scaleX"))
        };
        side("to") / side("from")
    });
    let (dx, dy) = hold.map_or((0.0, 0.0), |hold| (hold.dx, hold.dy));
    let rim = whole(0.015 * frame.width.min(frame.height));
    let (width, height) = (card.number("width"), card.number("height"));
    Edges::about(
        card.number("x") + width / 2.0 + dx,
        card.number("y") + height / 2.0 + dy,
        width * scale - 2.0 * rim,
        height * scale - 2.0 * rim,
    )
}

fn change(side: &mut Object, key: &str, to: impl Fn(f64) -> f64) {
    if let Some(value) = side.get(key).and_then(Value::as_f64) {
        side.put(key, round(to(value)));
    }
}

// Parts marked child go inside the main layer: their places are measured from its corner.
fn nest_children(placed: &mut [Placed]) {
    let Some(group) = find(placed, "") else {
        return;
    };
    let id = group.id.clone();
    let (x, y) = (group.layer.number("x"), group.layer.number("y"));
    for item in placed.iter_mut().filter(|item| item.part.child) {
        item.layer.put("parentId", id.as_str());
        change(&mut item.layer, "x", |value| value - x);
        change(&mut item.layer, "y", |value| value - y);
        for animation in &mut item.animations {
            for side in ["from", "to"] {
                if let Some(Value::Object(side)) = animation.get_mut(side) {
                    change(side, "x", |value| value - x);
                    change(side, "y", |value| value - y);
                }
            }
        }
    }
}
