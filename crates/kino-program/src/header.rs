//! The `//!` lines at the top of a program: its settings, inputs and sizes.

use crate::light::{self, Light};
use crate::{
    MAX_DATA, MAX_DOTS, MAX_HISTORY, MAX_INPUTS, MAX_MODELS, MAX_PARAMS, ProgramError, pieces,
};

/// What one setting holds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ParamKind {
    Number { min: f64, max: f64, default: f64 },
    Color { default: [f32; 4] },
}

/// One setting (`//! param amount 0..1 = 0.5` or `//! param tint color = #ff5500`).
#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub name: String,
    pub kind: ParamKind,
}

/// One other layer the program reads (`//! input other`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Input {
    pub name: String,
    /// How many times the picture's own detail it is drawn at (`//! input words x3`).
    pub detail: u8,
}

/// The pieces of a text layer that become one dot each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Units {
    Letters,
    Words,
    Lines,
    /// All of it as one: a phrase of several lines that falls as one body.
    Text,
}

impl Units {
    /// One of them, as the functions that read their boxes call it (`note_word`).
    pub fn one(self) -> &'static str {
        match self {
            Self::Letters => "letter",
            Self::Words => "word",
            Self::Lines => "line",
            Self::Text => "text",
        }
    }

    fn named(text: &str) -> Option<Self> {
        match text {
            "letters" => Some(Self::Letters),
            "words" => Some(Self::Words),
            "lines" => Some(Self::Lines),
            "text" => Some(Self::Text),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Letters => "letters",
            Self::Words => "words",
            Self::Lines => "lines",
            Self::Text => "text",
        }
    }
}

/// Where a floor or the side walls of moving dots are, in scene units from the layer's middle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Edge<T> {
    /// There is none.
    Open,
    /// The edges of the scene.
    Scene,
    At(T),
}

/// What dots that remember (`fly`) run into.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bumps {
    /// How much of a dot's size the others cannot enter; 0 when they pass through each other.
    pub solid: f32,
    /// The input whose solid part letters land on (`//! solid on rock`).
    pub on: Option<usize>,
    pub floor: Edge<f32>,
    pub walls: Edge<[f32; 2]>,
    /// How much speed comes back from a hit, and how much sliding along it costs.
    pub bounce: f32,
    pub friction: f32,
}

impl Bumps {
    /// Whether dots run into anything at all.
    pub fn any(&self) -> bool {
        self.solid > 0.0 || self.floor != Edge::Open || self.walls != Edge::Open
    }
}

/// How far one sees in a place with depth.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Far {
    /// Nothing is drawn past this distance.
    pub end: f32,
    /// Where things have faded two thirds into the sky; 0 is clear air.
    pub haze: f32,
    /// The share of what `solid` says that a ray goes at once, below 1 for bent or stretched shapes.
    pub stride: f32,
}

impl Default for Far {
    fn default() -> Self {
        Self {
            end: 20_000.0,
            haze: 0.0,
            stride: 0.9,
        }
    }
}

/// Everything the `//!` lines declare, and what of the music the code reads.
#[derive(Debug, Clone, PartialEq)]
pub struct Header {
    pub params: Vec<Param>,
    pub inputs: Vec<Input>,
    /// The lists of numbers it reads (`//! data bites`).
    pub data: Vec<String>,
    /// The 3D objects it reads (`//! model bust`).
    pub models: Vec<String>,
    /// The texts whose letters, words or lines the code asks the boxes of (`note_word(i)`): the
    /// number of the input, or nothing for the layer itself. Their rows follow those of `data`.
    pub boxes: Vec<(Option<usize>, Units)>,
    /// How many dots `scatter` moves.
    pub dots: u32,
    /// Dots start only where the layer is solid, not on an even grid.
    pub ink: bool,
    /// Each dot is one letter, word or line of a text layer; `dots` counts for nothing then.
    pub units: Option<Units>,
    /// How many times `bend` draws the surface, and `scatter` each of its dots.
    pub copies: u32,
    /// Squares a side of the bent surface.
    pub grid: u32,
    /// How many times `step` runs for one tick, and how many ticks a second has.
    pub steps: u32,
    pub rate: f32,
    /// The state's size as a share of the scene.
    pub scale: f32,
    /// How strongly a liquid (`force`) keeps its small swirls, and how fast it slows down.
    pub swirl: f32,
    pub drag: f32,
    pub bumps: Bumps,
    /// Sun, shadows, focus and shutter.
    pub light: Light,
    /// How far a ray goes into a place, when a line says so.
    pub far: Option<Far>,
    /// It draws a place with real depth (`solid`), which the scene's camera looks into.
    pub world: bool,
    /// How long the shutter of `paint` is open, in degrees of one frame: it is drawn at
    /// `light.looks` moments of it and averaged.
    pub open: f32,
    /// Frames kept for `before()` (as many again for `after()`), and the seconds between them.
    pub history: u32,
    pub every: f32,
    /// Between two kept frames the nearest one shows, instead of a mix of both.
    pub sharp: bool,
    /// Camera distance in scene units; 0 means the default.
    pub lens: f32,
    /// Dots and surfaces add their light.
    pub add: bool,
    /// The layer stays visible under its dots or surface.
    pub keep: bool,
    /// `paint` may draw outside the layer's box.
    pub spill: bool,
    /// `check` asks for it: pixels whose loops ran out of turns come out magenta.
    pub show_cut: bool,
    /// It draws the change between two shots (`//! transition`, or it names a shot).
    pub shots: bool,
    /// What lies under its layer can show: it reads `behind` or a shot, or it draws dots or a
    /// surface in place of the layer.
    pub see_through: bool,
    /// It reads `depth`, which only a clip or a picture has.
    pub depth: bool,
    /// Where its clock stops under reduced motion (`//! still 0.5`), as a share of its length.
    pub still: Option<f32>,
    /// It has a `fn still`, drawn in place of everything else under reduced motion.
    pub draws_still: bool,
    /// This text is the reduced motion version (`still::still_code`).
    pub only_still: bool,
    /// The code reads how the sound is now: bass, mids, treble, loud, hit or band.
    pub hears_sound: bool,
    /// The code reads where the beat is: beat, bar or beats.
    pub hears_beat: bool,
}

impl Header {
    /// Every name its lines give: what it is, and the name.
    pub fn settings(&self) -> impl Iterator<Item = (&'static str, &str)> {
        (self.params.iter().map(|p| ("setting", p.name.as_str())))
            .chain(self.inputs.iter().map(|i| ("input", i.name.as_str())))
            .chain(self.data.iter().map(|d| ("list", d.as_str())))
            .chain(self.models.iter().map(|m| ("model", m.as_str())))
    }

    /// Whether any word of the code needs the music.
    pub fn hears(&self) -> bool {
        self.hears_sound || self.hears_beat
    }
}

impl Default for Header {
    fn default() -> Self {
        Self {
            params: Vec::new(),
            inputs: Vec::new(),
            data: Vec::new(),
            models: Vec::new(),
            boxes: Vec::new(),
            dots: 40_000,
            ink: false,
            units: None,
            copies: 1,
            grid: 96,
            steps: 1,
            rate: 60.0,
            scale: 0.5,
            swirl: 0.1,
            drag: 0.2,
            bumps: Bumps {
                solid: 0.0,
                on: None,
                floor: Edge::Open,
                walls: Edge::Open,
                bounce: 0.2,
                friction: 0.5,
            },
            light: Light::default(),
            far: None,
            world: false,
            open: 0.0,
            history: 16,
            every: 1.0 / 30.0,
            sharp: false,
            lens: 0.0,
            add: false,
            keep: false,
            spill: false,
            show_cut: false,
            shots: false,
            see_through: false,
            depth: false,
            still: None,
            draws_still: false,
            only_still: false,
            hears_sound: false,
            hears_beat: false,
        }
    }
}

const LINES: &str = "param <name> <min>..<max> = <default> · param <name> color = #rrggbb · \
                     input <name> [x2|x3] · data <name> · model <name> · use <piece> · dots <n> [ink] · dots letters|words|lines|text · copies <n> · grid <n> · steps <n> · \
                     rate <per second> · scale <0.1..1> · swirl <0..1> · drag <0..20> · \
                      solid <0..1> · solid on <input> · floor [<y>|open] · walls [<left> <right>|open] · bounce <0..1> · friction <0..1> · \
                      history <n> every <seconds> sharp · lens <units> · blend add · \
                      keep layer · far <distance> · haze <distance> · stride <0.1..1> · spill · transition · still <0..1>";

pub(crate) fn is_name(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && text.len() <= 32
        && !text.starts_with("k_")
}

/// Reads `#rgb`, `#rrggbb` or `#rrggbbaa`.
pub fn read_color(text: &str) -> Option<[f32; 4]> {
    let hex = text.strip_prefix('#')?;
    if !hex.is_ascii() {
        return None;
    }
    let full: String = match hex.len() {
        3 => hex.chars().flat_map(|c| [c, c]).collect(),
        6 | 8 => hex.to_string(),
        _ => return None,
    };
    let mut out = [1.0; 4];
    for (i, slot) in out.iter_mut().enumerate().take(full.len() / 2) {
        *slot = f32::from(u8::from_str_radix(&full[i * 2..i * 2 + 2], 16).ok()?) / 255.0;
    }
    Some(out)
}

pub(crate) fn whole(
    line: u32,
    what: &str,
    text: Option<&str>,
    min: u32,
    max: u32,
) -> Result<u32, ProgramError> {
    text.and_then(|t| t.parse::<u32>().ok())
        .filter(|n| (min..=max).contains(n))
        .ok_or_else(|| {
            ProgramError::at(
                line,
                format!("`{what}` takes a whole number from {min} to {max}"),
            )
        })
}

pub(crate) fn decimal(
    line: u32,
    what: &str,
    text: Option<&str>,
    min: f32,
    max: f32,
) -> Result<f32, ProgramError> {
    text.and_then(|t| t.parse::<f32>().ok())
        .filter(|n| (min..=max).contains(n))
        .ok_or_else(|| {
            ProgramError::at(line, format!("`{what}` takes a number from {min} to {max}"))
        })
}

fn read_param(line: u32, rest: &str) -> Result<Param, ProgramError> {
    let bad = || {
        ProgramError::at(
            line,
            "a setting reads `//! param amount 0..1 = 0.5` or `//! param tint color = #ff5500`",
        )
    };
    let (left, default) = rest.split_once('=').ok_or_else(bad)?;
    let default = default.split_whitespace().next().ok_or_else(bad)?;
    let mut words = left.split_whitespace();
    let name = words.next().filter(|n| is_name(n)).ok_or_else(bad)?;
    let span: String = words.collect();
    let kind = if span == "color" || (span.is_empty() && default.starts_with('#')) {
        ParamKind::Color {
            default: read_color(default).ok_or_else(bad)?,
        }
    } else {
        let default: f64 = default.parse().map_err(|_| bad())?;
        let (min, max) = if span.is_empty() {
            (-1e6, 1e6)
        } else {
            let (a, b) = span.split_once("..").ok_or_else(bad)?;
            (a.parse().map_err(|_| bad())?, b.parse().map_err(|_| bad())?)
        };
        let fits = |n: f64| n.is_finite() && n >= min && n <= max;
        if !fits(default) || min >= max {
            return Err(ProgramError::at(
                line,
                format!("`{name}` starts at {default}, outside its range {min}..{max}"),
            ));
        }
        ParamKind::Number { min, max, default }
    };
    Ok(Param {
        name: name.to_string(),
        kind,
    })
}

/// The most corners all copies of a surface have together.
const MAX_CORNERS: u64 = 12_000_000;
/// The most times a second a simulation steps: 32 steps at the usual 60 ticks.
const MAX_STEPS_A_SECOND: f32 = 1_920.0;

/// How far from the layer's middle a floor or a wall can be.
const FAR: f32 = 100_000.0;

/// Reads every `//!` line of `code`.
pub fn read_header(code: &str) -> Result<Header, ProgramError> {
    let mut out = Header::default();
    let (mut floor, mut walls) = (None, None);
    let (mut solid, mut lands_on) = (None, None);
    let (mut used, mut carried) = (Vec::new(), Vec::new());
    for (index, raw) in code.lines().enumerate() {
        let line = index as u32 + 1;
        let Some(text) = raw.trim_start().strip_prefix("//!") else {
            continue;
        };
        let text = text.trim();
        let (word, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        let word = word.trim_end_matches(':');
        let mut words = rest.split_whitespace();
        match word {
            "" => {}
            "use" => pieces::read_use(line, words, &mut used)?,
            "piece" => carried.push(rest.trim()),
            "param" => {
                let param = read_param(line, rest)?;
                if out.params.iter().any(|p| p.name == param.name) {
                    // A piece may ask for what the program already declares.
                    if !carried.is_empty() {
                        continue;
                    }
                    return Err(ProgramError::at(
                        line,
                        format!("`{}` is declared twice", param.name),
                    ));
                }
                out.params.push(param);
            }
            "input" => {
                let name = words.next().filter(|n| is_name(n)).ok_or_else(|| {
                    ProgramError::at(line, "an input reads `//! input other`: one short name")
                })?;
                if out.inputs.iter().any(|i| i.name == name) {
                    if !carried.is_empty() {
                        continue;
                    }
                    return Err(ProgramError::at(
                        line,
                        format!("`{name}` is declared twice"),
                    ));
                }
                let detail = match words.next() {
                    None => 1,
                    Some("x2") => 2,
                    Some("x3") => 3,
                    Some(other) => {
                        return Err(ProgramError::at(
                            line,
                            format!(
                                "`{other}` after the input `{name}`: only `x2` or `x3`, how many times finer it is drawn, for a program that goes close to it"
                            ),
                        ));
                    }
                };
                out.inputs.push(Input {
                    name: name.to_string(),
                    detail,
                });
            }
            "data" => {
                let name = words.next().filter(|n| is_name(n)).ok_or_else(|| {
                    ProgramError::at(line, "a list reads `//! data bites`: one short name")
                })?;
                // Written twice it is still one list.
                if !out.data.iter().any(|d| d == name) {
                    out.data.push(name.to_string());
                }
            }
            "model" => {
                let name = words.next().filter(|n| is_name(n)).ok_or_else(|| {
                    ProgramError::at(line, "a 3D object reads `//! model bust`: one short name")
                })?;
                // A piece may ask for the one the program already has.
                if !out.models.iter().any(|m| m == name) {
                    out.models.push(name.to_string());
                }
            }
            "dots" => {
                let count = words.next();
                out.units = count.and_then(Units::named);
                if out.units.is_none() {
                    if count.is_some_and(|c| c.starts_with(|l: char| l.is_ascii_alphabetic())) {
                        return Err(ProgramError::at(
                            line,
                            "`dots` takes a number, or letters, words, lines or text (all of it as one) for a text layer",
                        ));
                    }
                    out.dots = whole(line, "dots", count, 1, MAX_DOTS)?;
                    out.ink = words.any(|w| w == "ink");
                }
            }
            "copies" => out.copies = whole(line, "copies", words.next(), 1, 2_000)?,
            "grid" => out.grid = whole(line, "grid", words.next(), 1, 512)?,
            "steps" => out.steps = whole(line, "steps", words.next(), 1, 32)?,
            "rate" => out.rate = decimal(line, "rate", words.next(), 1.0, 120.0)?,
            "scale" => out.scale = decimal(line, "scale", words.next(), 0.1, 1.0)?,
            "swirl" => out.swirl = decimal(line, "swirl", words.next(), 0.0, 1.0)?,
            "drag" => out.drag = decimal(line, "drag", words.next(), 0.0, 20.0)?,
            "solid" => {
                let mut next = words.next();
                if next != Some("on") {
                    solid = Some(decimal(line, "solid", next, 0.0, 1.0)?);
                    next = words.next();
                }
                if next == Some("on") {
                    if lands_on.is_some() {
                        return Err(ProgramError::at(line, "`solid on` takes one input"));
                    }
                    lands_on = Some((line, words.next().unwrap_or_default()));
                }
            }
            "bounce" => out.bumps.bounce = decimal(line, "bounce", words.next(), 0.0, 1.0)?,
            "friction" => out.bumps.friction = decimal(line, "friction", words.next(), 0.0, 1.0)?,
            "floor" => {
                floor = Some(match words.next() {
                    None => Edge::Scene,
                    Some("open") => Edge::Open,
                    y => Edge::At(decimal(line, "floor", y, -FAR, FAR)?),
                });
            }
            "walls" => {
                walls = Some(match words.next() {
                    None => Edge::Scene,
                    Some("open") => Edge::Open,
                    left => {
                        let left = decimal(line, "walls", left, -FAR, FAR)?;
                        let right = decimal(line, "walls", words.next(), -FAR, FAR)?;
                        if left >= right {
                            return Err(ProgramError::at(
                                line,
                                "`walls` takes the left one first: `//! walls -400 400`",
                            ));
                        }
                        Edge::At([left, right])
                    }
                });
            }
            "history" => {
                out.history = whole(line, "history", words.next(), 1, MAX_HISTORY)?;
                while let Some(word) = words.next() {
                    match word {
                        "every" => {
                            out.every = decimal(line, "every", words.next(), 0.005, 1.0)?;
                        }
                        "sharp" => out.sharp = true,
                        other => {
                            return Err(ProgramError::at(
                                line,
                                format!(
                                    "`{other}` means nothing here; write `//! history <n> every <seconds> sharp`"
                                ),
                            ));
                        }
                    }
                }
            }
            "lens" => out.lens = decimal(line, "lens", words.next(), 100.0, 100_000.0)?,
            "far" => {
                out.far.get_or_insert_default().end =
                    decimal(line, "far", words.next(), 100.0, 1e6)?;
            }
            "haze" => {
                out.far.get_or_insert_default().haze =
                    decimal(line, "haze", words.next(), 0.0, 1e6)?;
            }
            "stride" => {
                out.far.get_or_insert_default().stride =
                    decimal(line, "stride", words.next(), 0.1, 1.0)?;
            }
            "blend" => out.add = words.next() == Some("add"),
            "keep" => out.keep = true,
            "spill" => out.spill = true,
            "show" if words.next() == Some("cut") => out.show_cut = true,
            "transition" => out.shots = true,
            "still" => out.still = Some(decimal(line, "still", words.next(), 0.0, 1.0)?),
            "only" if words.next() == Some("still") => out.only_still = true,
            other => {
                if out.light.read(line, other, &mut words)? {
                    continue;
                }
                return Err(ProgramError::at(
                    line,
                    format!(
                        "unknown `//! {other}`; the lines are: {LINES} · {}",
                        light::LINES
                    ),
                ));
            }
        }
    }
    if let Some((line, name)) = used.iter().find(|(_, name)| !carried.contains(&&**name)) {
        return Err(ProgramError::at(
            *line,
            format!(
                "there is no piece of code named {name}; set_code {{name: \"{name}\", code: \"<WGSL>\"}} saves it"
            ),
        ));
    }
    if let Some((line, name)) = lands_on {
        let input = out.inputs.iter().position(|i| i.name == name);
        out.bumps.on = Some(input.ok_or_else(|| {
            ProgramError::at(
                line,
                format!(
                    "`solid on` names an input: `//! solid on rock` with a line `//! input rock` (not `{name}`)"
                ),
            )
        })?);
        if solid == Some(0.0) {
            return Err(ProgramError::at(
                line,
                "letters that land on something are solid themselves: leave `//! solid 0` out, and set `d.solid = 0.0` on those that pass through each other",
            ));
        }
        solid = solid.or(Some(1.0));
    }
    out.bumps.solid = solid.unwrap_or(0.0);
    // Dots that push each other need something to land on, so a floor and walls come with `solid`.
    let usual = if out.bumps.solid > 0.0 {
        (Edge::Scene, Edge::Scene)
    } else {
        (Edge::Open, Edge::Open)
    };
    out.bumps.floor = floor.unwrap_or(usual.0);
    out.bumps.walls = walls.unwrap_or(usual.1);
    let corners = 6 * u64::from(out.grid).pow(2) * u64::from(out.copies);
    if corners > MAX_CORNERS {
        return Err(ProgramError::new(format!(
            "grid {} with {} copies is {corners} corners a frame (at most {MAX_CORNERS}); lower one of them",
            out.grid, out.copies
        )));
    }
    if out.steps as f32 * out.rate > MAX_STEPS_A_SECOND {
        return Err(ProgramError::new(format!(
            "steps {} at rate {} runs more than {MAX_STEPS_A_SECOND} times a second; lower one of them",
            out.steps, out.rate
        )));
    }
    if out.params.len() > MAX_PARAMS {
        return Err(ProgramError::new(format!(
            "{} settings; a program takes at most {MAX_PARAMS}",
            out.params.len()
        )));
    }
    if out.inputs.len() > MAX_INPUTS {
        return Err(ProgramError::new(format!(
            "{} inputs; a program reads at most {MAX_INPUTS} other layers",
            out.inputs.len()
        )));
    }
    if out.data.len() > MAX_DATA {
        return Err(ProgramError::new(format!(
            "{} lists; a program reads at most {MAX_DATA}",
            out.data.len()
        )));
    }
    if out.models.len() > MAX_MODELS {
        return Err(ProgramError::new(format!(
            "{} models; a program reads at most {MAX_MODELS}",
            out.models.len()
        )));
    }
    Ok(out)
}
