//! What each move is called, says and takes (`data/moves.json`), and the reading of the fields an
//! agent gives one: every field is checked against its sheet before the move is built.
use super::kit::{Curve, EASE_NAMES, curve_of};
use crate::BlocksError;
use crate::scene::values::{Object, length_of, whole};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

/// One field of a move.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Field {
    pub key: String,
    pub kind: String,
    pub about: String,
    pub required: bool,
    /// One of the fields every move may have (ease, speed, color, accent, angle).
    pub shared: bool,
    /// A fine setting, listed only in the move's full help.
    pub knob: bool,
    /// Still read from old projects, never listed.
    pub retired: bool,
    /// The edit cuts the subject out for this field.
    pub cutout: Value,
    /// A color that can be measured from the shot ("auto").
    pub auto: Value,
    /// A timed word may say when it ends.
    pub ends: bool,
    /// A number is rounded to a whole one.
    pub whole: bool,
    /// The longest text.
    pub max: Option<usize>,
    /// The shortest and longest list.
    pub min: Option<usize>,
    pub most: Option<usize>,
    pub low: f64,
    pub high: f64,
    pub values: Vec<Value>,
    /// Words agents often send for a value.
    pub aliases: Map<String, Value>,
    /// Named amounts, each with its own range.
    pub keys: Map<String, Value>,
}

/// The moment of a move that belongs on a hit.
#[derive(Debug, Clone, Deserialize)]
pub struct Landing {
    /// What lands there, in words.
    pub on: String,
    /// Where it is, as a share of the move's length; None when its fields decide.
    pub share: Option<f64>,
}

/// What a move is, without the code that builds it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Sheet {
    pub name: String,
    pub about: String,
    pub fits: String,
    pub tags: Vec<String>,
    /// Its own length in seconds, and the shortest it can be.
    pub length: f64,
    pub shortest: Option<f64>,
    pub lasts: Option<String>,
    /// Stays to the end of the scene unless it is given a length.
    pub until_end: bool,
    pub lands: Option<Landing>,
    pub fields: Vec<Field>,
    pub one_of: Vec<Vec<String>>,
    pub any_of: Vec<Vec<String>>,
    /// Fields that may name a layer inside a group.
    pub nested: Option<Vec<String>>,
    pub needs_at: bool,
    /// Must start on a measured cue.
    pub needs_cue: bool,
    pub needs: Vec<String>,
    /// The deck may deal it as a set piece; false for a move only a cue motivates.
    #[serde(default = "dealt")]
    pub deal: bool,
    /// Reads how a clip's file holds its drawings.
    pub reads_holds: bool,
    pub example: Value,
    pub setup: String,
}

// A move is dealt unless its sheet says "deal": false.
fn dealt() -> bool {
    true
}

impl Sheet {
    pub fn field(&self, key: &str) -> Option<&Field> {
        self.fields.iter().find(|field| field.key == key)
    }

    fn keys(&self) -> String {
        let keys: Vec<&str> = self.fields.iter().map(|field| field.key.as_str()).collect();
        keys.join(", ")
    }
}

/// Every move, in the order the library lists them.
pub static SHEETS: LazyLock<Vec<Sheet>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../data/moves.json"))
        .expect("data/moves.json holds the move sheets")
});

/// Phase 2 optical transition move sheets, resolved alongside `SHEETS` by `sheet_named` while
/// keeping `SHEETS` unchanged for catalog parity.
pub(crate) static OPTICAL_SHEETS: LazyLock<Vec<Sheet>> = LazyLock::new(|| {
    serde_json::from_str(
        r#"[
  {"name":"whip-zoom","needsAt":true,"about":"overlapping velocity-ramped zoom whip with radial zoom blur, edge-fill mirror padding, chromatic fringe, and camera inertia settle","fits":"high-energy punch cuts between full-frame shots","tags":["zoom-through","motion-blur"],"length":0.55,"shortest":0.2,"example":{"from":"shot-a","to":"shot-b","at":1},"setup":"shot-a and shot-b, two full-frame pictures or videos","lands":{"on":"the cut","share":0.5},
   "fields":[
    {"key":"from","kind":"layer","required":true,"about":"the shot that leaves"},
    {"key":"to","kind":"layer","required":true,"about":"the shot that arrives"},
    {"key":"point","kind":"point","about":"[x, y] in % of from's box to zoom into (default center)"},
    {"key":"amount","kind":"number","low":1.2,"high":6,"about":"outgoing zoom punch scale (default 2.1)"},
    {"key":"settle","kind":"number","low":1.05,"high":2.5,"about":"incoming settle start scale (default 1.32)"},
    {"key":"blur","kind":"number","low":0,"high":1,"about":"peak zoom blur amount (default 0.72)"},
    {"key":"ease","kind":"ease","shared":true,"about":"optional easing curve override"},
    {"key":"speed","kind":"number","low":0.5,"high":4,"shared":true,"about":"speed multiplier (default 1)"}
   ]},
  {"name":"whip-spin","needsAt":true,"about":"overlapping rotational whip with spin blur, edge-fill mirror corner protection, chromatic fringe, and matched angular inertia","fits":"dynamic rhythmic scene turns","tags":["whip-pan","motion-blur"],"length":0.55,"shortest":0.2,"example":{"from":"shot-a","to":"shot-b","at":1,"direction":"cw"},"setup":"shot-a and shot-b, two full-frame pictures or videos","lands":{"on":"the cut","share":0.5},
   "fields":[
    {"key":"from","kind":"layer","required":true,"about":"the shot that leaves"},
    {"key":"to","kind":"layer","required":true,"about":"the shot that arrives"},
    {"key":"direction","kind":"choice","values":["cw","ccw","right","left"],"about":"spin direction (default cw)"},
    {"key":"angle","kind":"number","low":10,"high":180,"about":"outgoing spin angle in degrees (default 42)"},
    {"key":"blur","kind":"number","low":0,"high":90,"about":"peak spin blur angle in degrees (default 32)"},
    {"key":"ease","kind":"ease","shared":true,"about":"optional easing curve override"},
    {"key":"speed","kind":"number","low":0.5,"high":4,"shared":true,"about":"speed multiplier (default 1)"}
   ]},
  {"name":"film-burn","needsAt":true,"about":"overlapping organic optical film-burn bloom with highlight roll-off exposure and halation spill directly on the shots","fits":"editorial, documentary, or nostalgic transitions","tags":["light-leak"],"length":0.6,"shortest":0.25,"example":{"from":"shot-a","to":"shot-b","at":1,"side":"left"},"setup":"shot-a and shot-b, two full-frame pictures or videos","lands":{"on":"its brightest bloom moment","share":0.45},
   "fields":[
    {"key":"from","kind":"layer","required":true,"about":"the shot that leaves"},
    {"key":"to","kind":"layer","required":true,"about":"the shot that arrives"},
    {"key":"color","kind":"color","shared":true,"about":"mid burn color, hex (default #FF6A13)"},
    {"key":"accent","kind":"color","shared":true,"about":"hot bloom highlight color, hex (default #FFF3E0)"},
    {"key":"side","kind":"choice","values":["left","right"],"about":"burn origin edge (default seeded left or right)"},
    {"key":"ease","kind":"ease","shared":true,"about":"optional easing curve override"},
    {"key":"speed","kind":"number","low":0.5,"high":4,"shared":true,"about":"speed multiplier (default 1)"}
   ]},
  {"name":"subject-matte-wipe","needsAt":true,"about":"feathered GPU optical wipe centered on the subject with a glowing edge and subtle depth handoff","fits":"clean editorial reveals centered on a hero or face","tags":["mask-wipe"],"length":0.65,"shortest":0.25,"example":{"from":"shot-a","to":"shot-b","at":1,"shape":"iris"},"setup":"shot-a and shot-b, two full-frame pictures or videos","lands":{"on":"wipe start","share":0.0},
   "fields":[
    {"key":"from","kind":"layer","required":true,"about":"the shot that leaves"},
    {"key":"to","kind":"layer","required":true,"about":"the shot that arrives"},
    {"key":"shape","kind":"choice","values":["iris","circle","clock","diamond","barn"],"about":"GPU general wipe shape (default iris)"},
    {"key":"point","kind":"point","about":"[x, y] in % of to's box for wipe origin (default center)"},
    {"key":"softness","kind":"number","low":0,"high":100,"about":"wipe feather softness (default 18)"},
    {"key":"angle","kind":"number","low":-360,"high":360,"about":"clock wipe start angle in degrees (default -90)"},
    {"key":"color","kind":"color","shared":true,"about":"glowing optical edge color (default brand accent)"},
    {"key":"ease","kind":"ease","shared":true,"about":"optional easing curve override"},
    {"key":"speed","kind":"number","low":0.5,"high":4,"shared":true,"about":"speed multiplier (default 1)"}
   ]},
  {"name":"match-motion","needsAt":true,"about":"zero-frame velocity and scale continuity cut matching outgoing momentum directly into incoming motion","fits":"invisible action-match cuts between two shots","tags":["whip-pan"],"length":0.45,"shortest":0.15,"example":{"from":"shot-a","to":"shot-b","at":1,"direction":"up"},"setup":"shot-a and shot-b, two full-frame pictures or videos","lands":{"on":"the 0-frame cut","share":0.45},
   "fields":[
    {"key":"from","kind":"layer","required":true,"about":"the shot that leaves"},
    {"key":"to","kind":"layer","required":true,"about":"the shot that arrives"},
    {"key":"direction","kind":"choice","values":["up","down","left","right"],"about":"shared motion carry direction (default up)"},
    {"key":"scale","kind":"number","low":0,"high":0.3,"about":"matched scale momentum delta (default 0.08)"},
    {"key":"ease","kind":"ease","shared":true,"about":"optional easing curve override"},
    {"key":"speed","kind":"number","low":0.5,"high":4,"shared":true,"about":"speed multiplier (default 1)"}
   ]}
]"#,
    )
    .expect("valid optical move sheets JSON")
});

fn refuse<T>(message: String) -> Result<T, BlocksError> {
    Err(BlocksError::Recipe(message))
}

/// A value as a message shows it: a word without quotes.
fn shown(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_string)
}

fn same(a: &Value, b: &Value) -> bool {
    a == b || (a.is_number() && a.as_f64() == b.as_f64())
}

/// `value` as a number an animation can use.
fn number(value: &Value) -> Option<f64> {
    value.as_f64().filter(|value| value.is_finite())
}

fn is_hex(text: &str) -> bool {
    text.len() == 7
        && text.starts_with('#')
        && text[1..].bytes().all(|letter| letter.is_ascii_hexdigit())
}

/// Reads the fields a move was given; a field set to null counts as left out.
pub fn read_input(sheet: &Sheet, raw: &Object) -> Result<Object, BlocksError> {
    let name = &sheet.name;
    for (key, value) in raw {
        if !value.is_null() && sheet.field(key).is_none() {
            return refuse(format!(
                "{name} has no field \"{key}\". Its fields: {}.",
                sheet.keys()
            ));
        }
    }
    let mut input = Object::new();
    for field in &sheet.fields {
        match raw.get(&field.key).filter(|value| !value.is_null()) {
            Some(value) => {
                let label = format!("{name} {}", field.key);
                input.insert(field.key.clone(), read_field(&label, field, value)?);
            }
            None if field.required => {
                return refuse(format!("{name} needs {}: {}.", field.key, field.about));
            }
            None => {}
        }
    }
    for rule in &sheet.one_of {
        if rule.iter().filter(|key| input.contains_key(*key)).count() != 1 {
            return refuse(format!(
                "{name} needs exactly one of {}.",
                rule.join(" or ")
            ));
        }
    }
    for rule in &sheet.any_of {
        if !rule.iter().any(|key| input.contains_key(key)) {
            let about: Vec<&str> = rule
                .iter()
                .filter_map(|key| sheet.field(key).map(|field| field.about.as_str()))
                .collect();
            return refuse(format!(
                "{name} needs {}: {}.",
                rule.join(" or "),
                about.join("; or ")
            ));
        }
    }
    Ok(input)
}

fn read_text(label: &str, value: &Value, max: usize) -> Result<Value, BlocksError> {
    match value.as_str() {
        Some(text) if !text.trim().is_empty() && length_of(text) <= max => Ok(json!(text.trim())),
        _ => refuse(format!("{label} must be text of 1 to {max} characters.")),
    }
}

fn read_seconds(label: &str, value: &Value) -> Result<Value, BlocksError> {
    match number(value) {
        Some(seconds) if (0.0..=600.0).contains(&seconds) => Ok(value.clone()),
        _ => refuse(format!("{label} must be seconds from 0 to 600.")),
    }
}

/// A list of percents of a layer's box, each from -50 to 150.
fn percents(value: &Value, count: usize) -> Option<Vec<f64>> {
    let list = value.as_array().filter(|list| list.len() == count)?;
    list.iter()
        .map(|entry| number(entry).filter(|entry| (-50.0..=150.0).contains(entry)))
        .collect()
}

fn read_point(label: &str, value: &Value) -> Result<Value, BlocksError> {
    if percents(value, 2).is_none() {
        return refuse(format!(
            "{label} is [x, y] in percent of the layer's box, such as [50, 40]."
        ));
    }
    Ok(value.clone())
}

fn read_box(label: &str, value: &Value) -> Result<Value, BlocksError> {
    if percents(value, 4).is_none_or(|sides| sides[2] <= 0.0 || sides[3] <= 0.0) {
        return refuse(format!(
            "{label} is [x, y, width, height] in percent of the layer's box, such as [6, 8, 10, 12]."
        ));
    }
    Ok(value.clone())
}

/// An object with a `layer` and nothing but `keys`.
fn layer_with<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Object> {
    let map = value.as_object()?;
    let known = map.keys().all(|key| keys.contains(&key.as_str()));
    (known && map.get("layer").is_some_and(Value::is_string)).then_some(map)
}

fn read_field(label: &str, field: &Field, value: &Value) -> Result<Value, BlocksError> {
    let max = field.max.unwrap_or(200);
    let each = |read: &dyn Fn(usize, &Value) -> Result<Value, BlocksError>| {
        let (min, most) = (field.min.unwrap_or(1), field.most.unwrap_or(50));
        match value.as_array() {
            Some(list) if (min..=most).contains(&list.len()) => list
                .iter()
                .enumerate()
                .map(|(index, entry)| read(index, entry))
                .collect::<Result<Vec<_>, _>>()
                .map(Value::Array),
            _ => refuse(format!("{label} must be a list of {min} to {most}.")),
        }
    };
    let hex = |entry: &Value| {
        let text = entry.as_str().filter(|text| is_hex(text))?;
        Some(json!(text.to_uppercase()))
    };
    let takes_auto = !matches!(field.auto, Value::Null | Value::Bool(false));
    let auto = takes_auto && value == "auto";
    match field.kind.as_str() {
        "layer" | "picture" => read_text(label, value, 128),
        "layers" | "pictures" => each(&|_, entry| read_text(label, entry, 128)),
        "text" => read_text(label, value, max),
        "texts" => each(&|_, entry| read_text(label, entry, field.max.unwrap_or(40))),
        "ease" => {
            curve_of(value, label)?;
            Ok(value.clone())
        }
        "flags" => each(&|_, entry| match number(entry) {
            Some(flag) if flag == 0.0 || flag == 1.0 => Ok(entry.clone()),
            _ => refuse(format!(
                "{label} is a list of 1 (on) and 0 (off), such as [1, 1, 0, 1]."
            )),
        }),
        "color" | "colors" if auto => Ok(json!("auto")),
        "color" => match hex(value) {
            Some(color) => Ok(color),
            None => refuse(format!(
                "{label} is a hex color such as #FFFFFF{}.",
                if takes_auto { ", or \"auto\"" } else { "" }
            )),
        },
        "colors" => each(&|_, entry| match hex(entry) {
            Some(color) => Ok(color),
            None => refuse(format!(
                "{label} is a list of hex colors such as [\"#3BEA7A\", \"#E0308F\"]."
            )),
        }),
        "number" => match number(value) {
            Some(amount) if (field.low..=field.high).contains(&amount) => Ok(if field.whole {
                json!(whole(amount))
            } else {
                value.clone()
            }),
            _ => refuse(format!(
                "{label} must be a number from {} to {}.",
                field.low, field.high
            )),
        },
        "numbers" => each(&|_, entry| match number(entry) {
            Some(amount) if (field.low..=field.high).contains(&amount) => Ok(entry.clone()),
            _ => refuse(format!(
                "{label} is a list of numbers from {} to {}.",
                field.low, field.high
            )),
        }),
        "choice" => {
            if let Some(meant) = value.as_str().and_then(|word| field.aliases.get(word)) {
                return Ok(meant.clone());
            }
            if !field.values.iter().any(|entry| same(entry, value)) {
                let values: Vec<String> = field.values.iter().map(shown).collect();
                return refuse(format!("{label} is one of {}.", values.join(", ")));
            }
            Ok(value.clone())
        }
        "choices" => each(&|_, entry| {
            if !field.values.iter().any(|known| same(known, entry)) {
                let values: Vec<String> = field.values.iter().map(shown).collect();
                return refuse(format!("{label}: each one is {}.", values.join(" or ")));
            }
            Ok(entry.clone())
        }),
        "point" => read_point(label, value),
        "box" => read_box(label, value),
        "amounts" => read_amounts(label, field, value),
        "target" => {
            let Some(target) = layer_with(value, &["layer", "rect"]) else {
                return refuse(format!(
                    "{label} is {{layer, rect?}}: a layer (a phone's screen inside its group) and [x, y, width, height] in % of its box, such as {{layer: \"phone-screen\", rect: [0, 40, 100, 30]}}."
                ));
            };
            let mut found = Object::new();
            found.insert("layer".into(), read_text(label, &target["layer"], 128)?);
            if let Some(rect) = target.get("rect") {
                found.insert("rect".into(), read_box(&format!("{label}.rect"), rect)?);
            }
            Ok(Value::Object(found))
        }
        "stops" => read_stops(label, field.most.unwrap_or(8), value),
        "times" => each(&|_, entry| read_seconds(label, entry)),
        "timed" => each(&|index, entry| read_timed(&format!("{label}[{index}]"), field, entry)),
        other => refuse(format!("{label}: unknown field kind {other}.")),
    }
}

/// {name: number}: named amounts, each in its own range.
fn read_amounts(label: &str, field: &Field, value: &Value) -> Result<Value, BlocksError> {
    let range = |name: &str, end: &str| field.keys[name][end].as_f64().unwrap_or(0.0);
    let given = value
        .as_object()
        .filter(|map| map.keys().all(|key| field.keys.contains_key(key)));
    let Some(given) = given else {
        let names: Vec<String> = field.keys.keys().map(|name| format!("{name}?")).collect();
        let example: Vec<String> = field
            .keys
            .keys()
            .map(|name| format!("{name}: {}", range(name, "high") / 10.0))
            .collect();
        return refuse(format!(
            "{label} is {{{}}}: numbers, such as {{{}}}.",
            names.join(", "),
            example.join(", ")
        ));
    };
    for (name, amount) in given {
        let (low, high) = (range(name, "low"), range(name, "high"));
        if number(amount).is_none_or(|amount| !(low..=high).contains(&amount)) {
            return refuse(format!(
                "{label}.{name} must be a number from {low} to {high}."
            ));
        }
    }
    Ok(value.clone())
}

/// A layer, [x, y] in scene pixels, {layer, point?}, or a list of these: each one comes back as
/// {layer, point?} or {point}.
fn read_stops(label: &str, most: usize, value: &Value) -> Result<Value, BlocksError> {
    let hint = || {
        format!(
            "{label} is a layer, [x, y] in scene pixels, {{layer, point: [x%, y%]}}, or a list of up to {most} of these."
        )
    };
    let pixels = |entry: &Value| {
        entry.as_array().is_some_and(|pair| {
            pair.len() == 2
                && pair
                    .iter()
                    .all(|side| number(side).is_some_and(|side| side.abs() <= 20_000.0))
        })
    };
    let stop = |entry: &Value| -> Result<Value, BlocksError> {
        if entry.is_string() {
            return Ok(json!({ "layer": read_text(label, entry, 128)? }));
        }
        if pixels(entry) {
            return Ok(json!({ "point": entry }));
        }
        let Some(target) = layer_with(entry, &["layer", "point"]) else {
            return refuse(hint());
        };
        let mut found = Object::new();
        found.insert("layer".into(), read_text(label, &target["layer"], 128)?);
        if let Some(point) = target.get("point") {
            found.insert(
                "point".into(),
                read_point(&format!("{label}.point"), point)?,
            );
        }
        Ok(Value::Object(found))
    };
    let one;
    let entries: &[Value] = match value {
        Value::Array(list) if !pixels(value) => list,
        _ => {
            one = [value.clone()];
            &one
        }
    };
    if entries.is_empty() || entries.len() > most {
        return refuse(hint());
    }
    let stops: Result<Vec<Value>, BlocksError> = entries.iter().map(stop).collect();
    Ok(Value::Array(stops?))
}

/// {text, at, end?}: a word or a line and when it starts, in scene seconds.
fn read_timed(label: &str, field: &Field, value: &Value) -> Result<Value, BlocksError> {
    let Some(given) = value.as_object() else {
        let end = if field.ends { ", end?" } else { "" };
        return refuse(format!("{label} is {{text, at{end}}}."));
    };
    let get = |key: &str| given.get(key).unwrap_or(&Value::Null);
    // The list's own name in the message about its text, as for every list of texts.
    let list = label.rsplit_once('[').map_or(label, |(list, _)| list);
    let mut item = Object::new();
    item.insert(
        "text".into(),
        read_text(list, get("text"), field.max.unwrap_or(60))?,
    );
    item.insert(
        "at".into(),
        read_seconds(&format!("{label}.at"), get("at"))?,
    );
    if !get("end").is_null() {
        if !field.ends {
            return refuse(format!(
                "{label} has no end; each one lasts until the next."
            ));
        }
        let end = read_seconds(&format!("{label}.end"), get("end"))?;
        if end.as_f64() <= get("at").as_f64() {
            return refuse(format!("{label}.end must come after its at."));
        }
        item.insert("end".into(), end);
    }
    Ok(Value::Object(item))
}

/// What a field that takes a curve says it takes.
pub(crate) fn curve_hint() -> String {
    format!(
        "{}, [x1, y1, x2, y2] or steps-n (such as steps-4)",
        EASE_NAMES.join(", ")
    )
}

/// Reading a move's input while it is built.
pub trait Input {
    fn has(&self, key: &str) -> bool;
    fn text(&self, key: &str) -> Option<&str>;
    fn amount(&self, key: &str) -> Option<f64>;
    fn flag(&self, key: &str) -> Option<bool>;
    fn entries(&self, key: &str) -> Option<&[Value]>;
    fn texts(&self, key: &str) -> Vec<&str>;
    fn amounts(&self, key: &str) -> Option<Vec<f64>>;
    fn pair(&self, key: &str) -> Option<[f64; 2]>;
    fn rect(&self, key: &str) -> Option<[f64; 4]>;
    fn curve(&self, key: &str) -> Option<Curve>;
}

impl Input for Object {
    fn has(&self, key: &str) -> bool {
        self.get(key).is_some_and(|value| !value.is_null())
    }
    fn text(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(Value::as_str)
    }
    fn amount(&self, key: &str) -> Option<f64> {
        self.get(key).and_then(Value::as_f64)
    }
    fn flag(&self, key: &str) -> Option<bool> {
        self.get(key).and_then(Value::as_bool)
    }
    fn entries(&self, key: &str) -> Option<&[Value]> {
        self.get(key).and_then(Value::as_array).map(Vec::as_slice)
    }
    fn texts(&self, key: &str) -> Vec<&str> {
        let list = self.entries(key).unwrap_or_default();
        list.iter().filter_map(Value::as_str).collect()
    }
    fn amounts(&self, key: &str) -> Option<Vec<f64>> {
        let list = self.entries(key)?;
        Some(list.iter().filter_map(Value::as_f64).collect())
    }
    fn pair(&self, key: &str) -> Option<[f64; 2]> {
        self.amounts(key)?.try_into().ok()
    }
    fn rect(&self, key: &str) -> Option<[f64; 4]> {
        self.amounts(key)?.try_into().ok()
    }
    fn curve(&self, key: &str) -> Option<Curve> {
        self.get(key).and_then(|value| curve_of(value, key).ok())
    }
}
