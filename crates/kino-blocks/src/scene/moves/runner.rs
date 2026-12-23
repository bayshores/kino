//! Runs a move: one call that builds a designed set piece (a push through a shot, a whip pan,
//! captions word by word, ...) from the scene's own layers, uploaded pictures and the brand.
//!
//! A move's `build` says which layers to add and which animations to put on which layers; this
//! file times it and hands it the scene; `making` names what it makes and `stage` puts it in. A layer the move adds is
//! `<id>-<part>` (zoom-through-glow) and its animations `<layer>.<name>`. An animation it puts on
//! one of your layers is `<id>.<role>-<name>` (zoom-through.from-push), so running the same id
//! again takes away exactly what the move made before.
use super::fields::{Input, Sheet};
use super::ink::AlphaGrid;
use super::kit::{Curve, Span, curve_of, frame_share, span};
use super::making::changed_keys;
use super::stage::MoveScene;
use super::text::typed_layer;
use crate::BlocksError;
use crate::formats::RectBox;
use crate::scene::build::{Context, Logo, Media, Seeded};
use crate::scene::runner::FindMedia;
use crate::scene::style::{Face, Frame, Style};
use crate::scene::values::{Fields, Object, length_of, object, round};
use kino_anim::{EvalContext, enabled_animations, evaluate_layer, visible_by_operations};
use kino_schema::{Animation, Layer, LayerType};
use kino_text::FontRegistry;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::{Deref, DerefMut};

/// What was measured in the project's files, for the moves that read it.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    /// A file's size in pixels, by its src.
    pub sizes: BTreeMap<String, (f64, f64)>,
    /// Which cells of a picture are opaque, by its src.
    pub grids: BTreeMap<String, AlphaGrid>,
    /// The subjects found in a video layer's file, by the layer's ID.
    pub subjects: BTreeMap<String, Vec<Value>>,
    /// A shot's main hue at the move's start ({h, s, l, tones}), by the layer's ID.
    pub shot_colors: BTreeMap<String, Value>,
    /// Fonts the move asked for, ready to draw, by family.
    pub faces: BTreeMap<String, Face>,
    /// How a file holds its drawings ({frames, fps, repeated}), by its src.
    pub holds: BTreeMap<String, Value>,
    /// The music's tempo.
    pub bpm: Option<f64>,
    /// For a move that needs a cue: {at, cues, events}.
    pub cue: Option<Value>,
}

/// Where a move's span sits on its `at`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Align {
    Start,
    Center,
    End,
    /// The moment that belongs on a hit (a flash's peak, a whip's cut) sits on it.
    #[default]
    Land,
}

pub const ALIGNS: [&str; 4] = ["start", "center", "end", "land"];

impl Align {
    pub fn named(name: &str) -> Option<Self> {
        match name {
            "start" => Some(Self::Start),
            "center" => Some(Self::Center),
            "end" => Some(Self::End),
            "land" => Some(Self::Land),
            _ => None,
        }
    }

    /// Default alignment when `align` is omitted.
    ///
    /// Beat/cue-anchored moves and transitions with a landing point default to `Align::Land`
    /// so their impact peak or cut lands on the exact beat/cue frame instead of trailing it.
    pub fn default_for(sheet: &Sheet, at: Option<&str>, facts: &Facts) -> Self {
        if sheet.lands.is_none() {
            return Self::Start;
        }
        let beat_or_cue = at.is_some_and(|raw| {
            let trimmed = raw.trim_start();
            trimmed.starts_with("cue:")
                || trimmed.starts_with("beat:")
                || trimmed.starts_with("bar:")
                || trimmed.starts_with("hit:")
        });
        let is_transition = (sheet.field("from").is_some() && sheet.field("to").is_some())
            || (sheet.field("layer").is_some() && sheet.field("into").is_some());
        if beat_or_cue
            || is_transition
            || facts.cue.is_some()
            || facts.bpm.is_some()
            || at.is_none()
        {
            Self::Land
        } else {
            Self::Start
        }
    }

    /// Resolve an explicit `align` string or fall back to [`Align::default_for`].
    pub fn resolve(
        explicit: Option<&str>,
        sheet: &Sheet,
        at: Option<&str>,
        facts: &Facts,
    ) -> Result<Self, BlocksError> {
        match explicit {
            Some(word) => Self::named(word).ok_or_else(|| {
                BlocksError::Recipe(format!("align is one of {}.", ALIGNS.join(", ")))
            }),
            None => Ok(Self::default_for(sheet, at, facts)),
        }
    }
}

/// How a move is run.
pub struct MoveOptions<'a> {
    pub id: &'a str,
    /// What `read_input` read.
    pub input: &'a Object,
    /// The scene as it is without this move.
    pub scene: &'a MoveScene,
    pub style: &'a Style,
    pub fonts: &'a FontRegistry,
    /// Seconds of its `at`.
    pub start: f64,
    pub align: Align,
    /// Seconds it lasts, or None for the move's own length.
    pub dur: Option<f64>,
    pub media: &'a FindMedia<'a>,
    pub logo: Option<Logo>,
    pub reduced: bool,
    pub seed: f64,
    /// The brand chose its own fonts, so the move uses them and not its own pick.
    pub brand_fonts: bool,
    /// The project's frame rate.
    pub fps: f64,
    pub facts: &'a Facts,
}

/// The length a move has for these fields, where it is not the one on its sheet.
#[derive(Debug, Clone, Copy, Default)]
pub struct Timing {
    pub length: Option<f64>,
    pub shortest: Option<f64>,
}

/// What decides a move's length and landing besides its fields.
#[derive(Debug, Clone, Copy)]
pub struct Pacing {
    pub duration: f64,
    pub reduced: bool,
    pub fps: f64,
}

type Build = fn(&mut Ctx, &Object) -> Result<Finish, BlocksError>;

/// The code of a move.
#[derive(Clone, Copy)]
pub struct Behavior {
    pub build: Build,
    pub timing: Option<fn(&Object, Pacing) -> Timing>,
    /// The landing as a share of the move's length, for a move whose fields decide it.
    pub lands: Option<fn(&Object, Pacing) -> f64>,
}

impl Behavior {
    pub const fn new(build: Build) -> Self {
        Self {
            build,
            timing: None,
            lands: None,
        }
    }
    pub const fn timing(mut self, timing: fn(&Object, Pacing) -> Timing) -> Self {
        self.timing = Some(timing);
        self
    }
    pub const fn lands(mut self, lands: fn(&Object, Pacing) -> f64) -> Self {
        self.lands = Some(lands);
        self
    }
}

/// What a move says when it is built: only what differs from its sheet and its span.
#[derive(Debug, Clone, Default)]
pub struct Finish {
    pub start: Option<f64>,
    pub end: Option<f64>,
    /// The techniques it used, when a field left one out.
    pub tags: Option<Vec<String>>,
    /// Moments for sound: {name, time, ...} in scene seconds.
    pub cues: Vec<Value>,
    /// The cue that motivates an accent: {cue, at, motive, weight}.
    pub trigger: Option<Value>,
}

impl Finish {
    pub fn at(end: f64) -> Self {
        Self {
            end: Some(end),
            ..Self::default()
        }
    }
}

/// Where a new layer goes in the stack.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Place {
    #[default]
    Top,
    Bottom,
    Below(String),
    Above(String),
}

impl Place {
    pub fn below(layer: &Object) -> Self {
        Self::Below(layer.string("id").to_string())
    }
    pub fn above(layer: &Object) -> Self {
        Self::Above(layer.string("id").to_string())
    }
    pub(super) fn beside(&self) -> Option<&str> {
        match self {
            Self::Below(id) | Self::Above(id) => Some(id),
            _ => None,
        }
    }
}

/// A layer the move added: its place in the list of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Part(pub(super) usize);

/// Where the landing point ended up.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Landed {
    pub at: f64,
    /// Seconds before `at` the move starts.
    pub offset: f64,
    pub shortened: bool,
    /// Seconds after `at` it lands, when there was no room before it.
    pub late: Option<f64>,
}

/// An animation on one of the scene's own layers.
#[derive(Debug, Clone)]
pub struct OnLayer {
    pub layer: String,
    pub animation: Object,
    pub(super) role: Option<String>,
}

/// What a move made, before it is put into the scene.
#[derive(Debug, Clone)]
pub struct MadeMove {
    pub added: Vec<(Object, Place)>,
    pub animations: Vec<OnLayer>,
    pub(super) raises: Vec<(String, String)>,
    pub(super) sets: Vec<(String, Object)>,
    pub start: f64,
    pub end: f64,
    pub notes: Vec<String>,
    pub tags: Vec<String>,
    pub cues: Vec<Value>,
    pub trigger: Option<Value>,
    pub landing: Option<Landed>,
}

/// A layer anywhere in the scene, with its box in the coordinates of the top-level layer that
/// holds it.
pub struct Inside<'a> {
    pub layer: &'a Object,
    pub top: &'a str,
    pub area: RectBox,
}

pub(super) fn refuse<T>(message: String) -> Result<T, BlocksError> {
    Err(BlocksError::Recipe(message))
}

/// What a move builds with. The style, frame, fonts and seeded choices come from `Context`.
pub struct Ctx<'a> {
    inner: Context<'a>,
    sheet: &'static Sheet,
    scene: &'a MoveScene,
    /// The scene's layers again, as the animation engine reads them.
    pub(super) typed: Vec<Layer>,
    media: &'a FindMedia<'a>,
    input: &'a Object,
    pub facts: &'a Facts,
    pub id: &'a str,
    pub start: f64,
    pub duration: f64,
    pub end: f64,
    /// The length the agent gave, for a move that otherwise times itself.
    pub dur: Option<f64>,
    pub scene_duration: f64,
    pub align: Align,
    pub fps: f64,
    pub speed: f64,
    pub brand_fonts: bool,
    pub(super) added: Vec<(Object, Place)>,
    pub(super) animations: Vec<OnLayer>,
    pub(super) notes: Vec<String>,
    pub(super) raises: Vec<(String, String)>,
    pub(super) sets: Vec<(String, Object)>,
    pub(super) names: BTreeSet<String>,
    /// Layers inside a group a move works on as they are, each with its group.
    pub(super) lifted: Vec<(String, Option<String>)>,
    /// The first mistake in a move's own code (a name used twice); said when the build ends.
    pub(super) mistake: Option<String>,
}

impl<'a> Deref for Ctx<'a> {
    type Target = Context<'a>;
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl DerefMut for Ctx<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

/// A move's clock under its speed field: each moment's distance from the key moment is divided by
/// the speed, and a moment inside the move's span stays inside it.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    pivot: f64,
    speed: f64,
    start: f64,
    end: f64,
}

impl Pace {
    pub fn at(self, time: f64) -> f64 {
        if self.speed == 1.0 {
            return time;
        }
        let moved = self.pivot + (time - self.pivot) / self.speed;
        moved.max(time.min(self.start)).min(time.max(self.end))
    }

    pub fn span(self, start: f64, duration: f64) -> Span {
        if self.speed == 1.0 {
            return span(start, duration);
        }
        let from = self.at(start);
        span(from, self.at(start + duration) - from)
    }
}

fn parent_of(layer: &Object) -> Option<&str> {
    layer.get("parentId").and_then(Value::as_str)
}

pub(super) fn made_by(layer: &Object, id: &str) -> bool {
    layer
        .get("move")
        .is_some_and(|made| made["instance"].as_str() == Some(id))
}

/// Where every layer sits inside its groups, and what each looks like at a time.
struct Stack<'s> {
    layers: &'s [Object],
    typed: &'s [Layer],
}

impl Stack<'_> {
    fn index(&self, id: &str) -> Option<usize> {
        self.layers
            .iter()
            .position(|layer| layer.string("id") == id)
    }

    fn shown(&self, index: usize, time: f64) -> bool {
        let layer = &self.typed[index];
        if !layer.visible || !visible_by_operations(&layer.animations, time) {
            return false;
        }
        if layer.layer_type == LayerType::Video && layer.media_duration > 0.0 {
            let begins = layer.media_start;
            if time < begins || time > begins + layer.media_duration {
                return false;
            }
        }
        let opacity = evaluate_layer(layer, time, &EvalContext::layer_default())
            .map_or(layer.opacity, |state| state.opacity);
        if opacity <= 0.02 {
            return false;
        }
        layer.layer_type != LayerType::Group
            || self.layers.iter().enumerate().any(|(child, part)| {
                parent_of(part) == Some(layer.id.as_str()) && self.shown(child, time)
            })
    }

    /// The earliest time from `earliest` to `at` since which a layer has been on screen up to
    /// `at`: its cut in, when that falls in the window.
    fn shown_since(&self, index: usize, at: f64, earliest: f64, fps: f64) -> f64 {
        let step = 1.0 / fps;
        let mut shown_from = at;
        let mut time = at - step;
        loop {
            let probe = earliest.max(time);
            if !self.shown(index, probe) {
                // The cut sits between the two: halve the gap to a millisecond.
                let (mut hidden, mut seen) = (probe, shown_from);
                while seen - hidden > 0.001 {
                    let middle = (hidden + seen) / 2.0;
                    if self.shown(index, middle) {
                        seen = middle;
                    } else {
                        hidden = middle;
                    }
                }
                return seen;
            }
            shown_from = probe;
            if probe <= earliest + 1e-9 {
                return earliest;
            }
            time -= step;
        }
    }
}

/// Where a move of `duration` starts so that it starts at, is centered on or ends at `at`. One
/// that would start before 0 s is refused, not cut short.
fn aligned_start(at: f64, duration: f64, align: Align, name: &str) -> Result<f64, BlocksError> {
    let (start, word) = match align {
        Align::End => (at - duration, "end"),
        Align::Center => (at - duration / 2.0, "center"),
        Align::Start | Align::Land => (at, "start"),
    };
    if start < -1e-9 {
        return refuse(format!(
            "{name} with align:\"{word}\" would start at {} s; give a later at or a shorter dur.",
            round(start)
        ));
    }
    Ok(round(start.max(0.0)))
}

/// Builds a move without changing the scene.
pub fn run_move(
    sheet: &'static Sheet,
    behavior: &Behavior,
    options: &MoveOptions,
) -> Result<MadeMove, BlocksError> {
    let &MoveOptions {
        input,
        scene,
        style,
        fps,
        reduced,
        ..
    } = options;
    let name = sheet.name.as_str();
    let at = options.start;
    let typed = scene
        .layers
        .iter()
        .map(typed_layer)
        .collect::<Result<Vec<Layer>, _>>()?;
    let stack = Stack {
        layers: &scene.layers,
        typed: &typed,
    };
    let mut notes = Vec::new();
    let pacing = |duration: f64| Pacing {
        duration,
        reduced,
        fps,
    };

    let own = behavior
        .timing
        .map(|timing| timing(input, pacing(sheet.length)))
        .unwrap_or_default();
    let shortest = own.shortest.or(sheet.shortest);
    let length = own.length.unwrap_or(sheet.length);
    if input.has("frames") && options.dur.is_some() {
        return refuse(format!("{name} takes frames or dur, not both."));
    }
    let mut duration = options.dur.unwrap_or(if sheet.until_end {
        (scene.duration - at).max(0.1)
    } else {
        length
    });
    if let (Some(dur), Some(shortest)) = (options.dur, shortest)
        && dur < shortest - 1e-6
    {
        let hint = if sheet.field("frames").is_some() {
            " (or frames:1 for one frame)"
        } else {
            ""
        };
        return refuse(format!(
            "{name} needs dur of at least {} s{hint}.",
            round(shortest)
        ));
    }

    let landing_offset = |duration: f64| -> Option<f64> {
        let share = match behavior.lands {
            Some(lands) => lands(input, pacing(duration)),
            None => sheet.lands.as_ref()?.share?,
        };
        Some(share.clamp(0.0, 1.0) * duration)
    };
    let mut align = options.align;
    let mut landing = None;
    let mut start = None;
    if align == Align::Land {
        match landing_offset(duration) {
            None => {
                notes.push(format!(
                    "{name} has no landing point yet, so it starts on its at"
                ));
                align = Align::Start;
            }
            Some(offset) if offset > 1e-6 => {
                // Not before the scene, nor before the cut that brought the shot it works on.
                let mut offset = offset;
                let mut floor = (at - offset).max(0.0);
                for key in ["layer", "from"] {
                    let takes_layer = sheet.field(key).is_some_and(|field| field.kind == "layer");
                    if takes_layer
                        && let Some(index) = input.text(key).and_then(|id| stack.index(id))
                    {
                        floor = floor.max(stack.shown_since(index, at, floor, fps));
                    }
                }
                let mut landed = Landed {
                    at,
                    offset: round(offset),
                    shortened: false,
                    late: None,
                };
                if at - offset < floor - 1e-6 {
                    // A landing that is a share of the length fits in a shorter move; one that is
                    // not (a punch-in's snap) lands late.
                    let room = at - floor;
                    let shorter = room / (offset / duration);
                    let fits = shorter >= shortest.unwrap_or(0.0).max(1.0 / fps) - 1e-6
                        && landing_offset(shorter).is_some_and(|offset| offset <= room + 1e-6);
                    if fits {
                        notes.push(format!(
                            "shortened from {} s to {} s so it starts at {} s (the scene's start or the cut before it) and still lands on {} s",
                            round(duration), round(shorter), round(floor), round(at)
                        ));
                        duration = shorter;
                        landed.shortened = true;
                    } else {
                        notes.push(format!(
                            "lands {} s after {} s: no room before it (it starts at {} s, the scene's start or the cut before it)",
                            round(offset - room), round(at), round(floor)
                        ));
                        landed.late = Some(round(offset - room));
                    }
                    offset = room;
                    landed.offset = round(offset);
                }
                landing = Some(landed);
                start = Some(round((at - offset).max(0.0)));
            }
            Some(_) => {}
        }
    }
    let start = match start {
        Some(start) => start,
        None if align == Align::Land => round(at),
        None => aligned_start(at, duration, align, name)?,
    };

    let mut ctx = Ctx {
        inner: Context {
            recipe: name_of(sheet),
            style,
            frame: Frame {
                width: scene.width,
                height: scene.height,
            },
            fonts: options.fonts,
            reduced,
            logo: options.logo.clone(),
            rng: Seeded::new(options.seed * 7919.0 + length_of(name) as f64 * 31.0),
            used: BTreeSet::new(),
        },
        sheet,
        scene,
        typed,
        media: options.media,
        input,
        facts: options.facts,
        id: options.id,
        start: round(start),
        duration: round(duration),
        end: round(start + duration),
        dur: options.dur,
        scene_duration: scene.duration,
        align,
        fps,
        speed: input.amount("speed").unwrap_or(1.0),
        brand_fonts: options.brand_fonts,
        added: Vec::new(),
        animations: Vec::new(),
        notes,
        raises: Vec::new(),
        sets: Vec::new(),
        names: BTreeSet::new(),
        lifted: Vec::new(),
        mistake: None,
    };
    let finish = (behavior.build)(&mut ctx, input)?;
    if let Some(mistake) = ctx.mistake.take() {
        return refuse(mistake);
    }
    ctx.show_revealed();
    ctx.rest_hidden();

    let end = round(finish.end.unwrap_or(ctx.end));
    if end > scene.duration + 1e-6 {
        return refuse(format!(
            "{name} {} would end at {end} s, after the scene ends ({} s). Start it earlier, shorten dur, or lengthen the scene (retime {{scene, duration}}).",
            options.id, scene.duration
        ));
    }
    for (layer, _) in &mut ctx.added {
        layer.remove("lines");
    }
    Ok(MadeMove {
        added: ctx.added,
        animations: ctx.animations,
        raises: ctx.raises,
        sets: ctx.sets,
        start: round(finish.start.unwrap_or(ctx.start)),
        end,
        notes: ctx.notes,
        tags: finish.tags.unwrap_or_else(|| sheet.tags.clone()),
        cues: finish.cues,
        trigger: finish.trigger,
        landing,
    })
}

fn name_of(sheet: &'static Sheet) -> &'static str {
    sheet.name.as_str()
}

impl<'a> Ctx<'a> {
    /// The move's name, for messages.
    pub fn name(&self) -> &'static str {
        name_of(self.sheet)
    }

    /// A refusal that names the move first.
    pub fn refuse<T>(&self, message: impl std::fmt::Display) -> Result<T, BlocksError> {
        refuse(format!("{} {message}", self.name()))
    }

    fn stack(&self) -> Stack<'_> {
        Stack {
            layers: &self.scene.layers,
            typed: &self.typed,
        }
    }

    pub(super) fn find(&self, id: &str) -> Option<&'a Object> {
        let scene = self.scene;
        scene.layers.iter().find(|layer| layer.string("id") == id)
    }

    // ---- fields ---------------------------------------------------------------------------

    /// The move's main curve: its ease field when given, else `fallback`.
    pub fn ease(&self, fallback: Curve) -> Curve {
        self.input
            .get("ease")
            .and_then(|value| curve_of(value, "ease").ok())
            .unwrap_or(fallback)
    }

    /// The move's color field `key` when given, else `fallback`: a hex or a look role (accent,
    /// surface, bg, text).
    pub fn color(&self, key: &str, fallback: &str) -> String {
        match self.input.text(key) {
            Some(color) => color.to_string(),
            None => self.inner.style.paint(fallback).to_string(),
        }
    }

    /// The move's clock about `pivot`, its key moment.
    pub fn pace(&self, pivot: f64) -> Pace {
        Pace {
            pivot,
            speed: self.speed,
            start: self.start,
            end: self.end,
        }
    }

    pub fn picture(&self, name: &str) -> Result<Media, BlocksError> {
        (self.media)(name)
    }

    pub fn note(&mut self, text: impl Into<String>) {
        self.notes.push(text.into());
    }

    // ---- the scene's layers ---------------------------------------------------------------

    /// Every layer of the scene, groups' parts too, bottom of the stack first.
    pub fn scene_layers(&self) -> &'a [Object] {
        &self.scene.layers
    }

    /// The records of the other moves already in this scene.
    pub fn scene_moves(&self) -> impl Iterator<Item = &'a Value> + use<'a> {
        let (scene, id) = (self.scene, self.id);
        scene
            .moves
            .iter()
            .filter(move |entry| entry["id"].as_str() != Some(id))
    }

    /// One of the scene's layers. Moves work on top-level layers, except in the fields their
    /// sheet lists as nested: there a layer inside a group works as itself, and the parts the
    /// move adds beside it go in its group.
    pub fn layer(&mut self, id: &str, field: &str) -> Result<&'a Object, BlocksError> {
        let Some(found) = self.find(id) else {
            return self.refuse(format!("{field}: no layer \"{id}\" in this scene."));
        };
        let sound = found.string("type") == "audio";
        let mine = made_by(found, self.id);
        let nested = self.sheet.nested.as_ref();
        if nested.is_some_and(|fields| fields.iter().any(|name| name == field)) && !sound && !mine {
            if found.get("isMask") == Some(&Value::Bool(true)) {
                return self.refuse(format!(
                    "{field}: {id} is a mask; give the layer it masks or its group."
                ));
            }
            self.lift(id, parent_of(found), field)?;
            return Ok(found);
        }
        if parent_of(found).is_some() {
            return self.group_around(found, field);
        }
        if sound {
            return self.refuse(format!(
                "{field}: {id} is a sound; give a layer that is drawn."
            ));
        }
        if mine {
            return self.refuse(format!(
                "{field}: {id} was made by this move; give one of your own layers."
            ));
        }
        if nested.is_some() {
            self.lift(id, None, field)?;
        }
        Ok(found)
    }

    /// The layer a field names.
    pub fn named(&mut self, field: &str) -> Result<&'a Object, BlocksError> {
        let input = self.input;
        self.layer(input.text(field).unwrap_or_default(), field)
    }

    /// The layers a list field names.
    pub fn all_named(&mut self, field: &str) -> Result<Vec<&'a Object>, BlocksError> {
        let input = self.input;
        let ids = input.texts(field);
        ids.into_iter().map(|id| self.layer(id, field)).collect()
    }

    // Every layer a nested move reads must share one group's coordinates.
    fn lift(&mut self, id: &str, group: Option<&str>, field: &str) -> Result<(), BlocksError> {
        let other = self
            .lifted
            .iter()
            .find(|(_, parent)| parent.as_deref() != group);
        if let Some((other, _)) = other {
            return self.refuse(format!(
                "{field}: {id} and {other} must be in the same group (or both at the top level)."
            ));
        }
        if !self.lifted.iter().any(|(known, _)| known == id) {
            self.lifted
                .push((id.to_string(), group.map(str::to_string)));
        }
        Ok(())
    }

    // A layer alone in its group (frame wraps one in a <layer>-camera group): the group is meant.
    fn group_around(&mut self, found: &'a Object, field: &str) -> Result<&'a Object, BlocksError> {
        let id = found.string("id");
        let mut chain = vec![id];
        let mut top = found;
        while let Some(parent) = parent_of(top).and_then(|parent| self.find(parent)) {
            top = parent;
            chain.push(top.string("id"));
        }
        let alone = self.scene.layers.iter().all(|layer| {
            !parent_of(layer).is_some_and(|parent| chain.contains(&parent))
                || chain.contains(&layer.string("id"))
        });
        if !alone {
            return self.refuse(format!(
                "{field}: {id} is inside a group; give the group instead (moves work on top-level layers)."
            ));
        }
        let note = format!("{field}: {}, the group around {id}", top.string("id"));
        if !self.notes.contains(&note) {
            self.notes.push(note);
        }
        self.layer(top.string("id"), field)
    }

    /// A layer anywhere in the scene and its box in the coordinates of the top-level layer that
    /// holds it (its parts' x and y added up; a part's own scale is left out).
    pub fn inside(&self, id: &str, field: &str) -> Result<Inside<'a>, BlocksError> {
        let Some(found) = self.find(id) else {
            return self.refuse(format!("{field}: no layer \"{id}\" in this scene."));
        };
        let (mut x, mut y, mut at) = (0.0, 0.0, found);
        while let Some(parent) = parent_of(at).and_then(|parent| self.find(parent)) {
            x += at.number("x");
            y += at.number("y");
            at = parent;
        }
        Ok(Inside {
            layer: found,
            top: at.string("id"),
            area: RectBox::new(x, y, found.number("width"), found.number("height")),
        })
    }

    /// The groups around a layer, nearest first.
    pub fn parents(&self, id: &str) -> Vec<&'a Object> {
        let mut chain = Vec::new();
        let mut at = self.find(id);
        while let Some(parent) = at.and_then(parent_of).and_then(|parent| self.find(parent)) {
            chain.push(parent);
            at = Some(parent);
        }
        chain
    }

    /// The scene's top-level layers that are drawn, bottom of the stack first.
    pub fn top_layers(&self) -> Vec<&'a Object> {
        self.in_group(None)
    }

    /// The drawn layers beside a layer in its own group (or at the top level).
    pub fn siblings(&self, id: &str) -> Vec<&'a Object> {
        let group = self.find(id).and_then(parent_of);
        let mut found = self.in_group(group);
        found.retain(|layer| layer.string("id") != id);
        found
    }

    fn in_group(&self, group: Option<&str>) -> Vec<&'a Object> {
        let layers = self.scene_layers().iter();
        layers
            .filter(|layer| parent_of(layer) == group && layer.string("type") != "audio")
            .collect()
    }

    /// Where a layer is in the stack: a higher number is drawn on top; -1 when it is not there.
    pub fn order(&self, id: &str) -> i64 {
        self.stack().index(id).map_or(-1, |index| index as i64)
    }

    /// Whether a layer is on screen at `time`: not switched off, not hidden by its show and hide
    /// steps, inside its clip's time, over 2% opacity, and for a group with a part on screen.
    pub fn shown_at(&self, id: &str, time: f64) -> bool {
        let stack = self.stack();
        stack
            .index(id)
            .is_some_and(|index| stack.shown(index, time))
    }

    /// A scene layer as drawn at `time`, its own animations applied; in its group's coordinates.
    pub fn state_at(&self, id: &str, time: f64) -> Result<Layer, BlocksError> {
        let Some(index) = self.stack().index(id) else {
            return self.refuse(format!("layer: no layer \"{id}\" in this scene."));
        };
        evaluate_layer(&self.typed[index], time, &EvalContext::layer_default())
            .map_err(|problem| BlocksError::InvalidInput(format!("layer {id}: {problem}")))
    }

    /// The layer as the animation engine reads it, at rest.
    pub fn typed(&self, id: &str) -> Option<&Layer> {
        self.stack().index(id).map(|index| &self.typed[index])
    }

    /// A layer's box on screen at `time`, its own moves and its scale about its center applied.
    pub fn box_at(&self, id: &str, time: f64) -> Result<RectBox, BlocksError> {
        Ok(drawn_box(&self.state_at(id, time)?))
    }

    /// When the layer's own animations of `keys` (such as x, scaleX) that play between `from` and
    /// `until` have finished; `from` when none do. A long push starts then, so it follows their
    /// motion instead of freezing the layer where it started.
    pub fn settled_at(&self, id: &str, keys: &[&str], from: f64, until: f64) -> f64 {
        let own = format!("{}.", self.id);
        let mut at = from;
        for animation in self.enabled_on(id) {
            let name = animation.string("id");
            // A recipe's hold drift gives way: the move starts over it.
            if animation.string("kind") == "effect"
                || name.starts_with(&own)
                || name.ends_with(".hold")
                || !changed_keys(&animation)
                    .iter()
                    .any(|key| keys.contains(&key.as_str()))
            {
                continue;
            }
            let begins = animation.number("start");
            let ends = begins + animation.number("duration");
            if ends > from && begins < until {
                at = at.max(ends);
            }
        }
        round(at)
    }

    /// A layer's switched-on animations, its groups of them flattened.
    pub fn enabled_on(&self, id: &str) -> Vec<Object> {
        let animations = self
            .typed(id)
            .and_then(|layer| enabled_animations(&layer.animations).ok())
            .unwrap_or_default();
        let json = |animation: &Animation| serde_json::to_value(animation).ok().map(object);
        animations.iter().filter_map(json).collect()
    }

    /// The layer and every layer inside it that is a picture or a clip.
    pub fn media_of(&self, id: &str) -> Vec<&'a Object> {
        let within = |layer: &Object| {
            layer.string("id") == id
                || self
                    .parents(layer.string("id"))
                    .iter()
                    .any(|group| group.string("id") == id)
        };
        let layers = self.scene_layers().iter();
        layers
            .filter(|layer| matches!(layer.string("type"), "video" | "image") && within(layer))
            .collect()
    }

    /// The video layers a scene layer is or holds.
    pub fn clips_of(&self, id: &str) -> Vec<&'a Object> {
        let mut clips = self.media_of(id);
        clips.retain(|layer| layer.string("type") == "video");
        clips
    }
}

/// The share of the frame a layer must fill to count as covering it.
const COVERS: f64 = 0.9;

impl Ctx<'_> {
    /// Whether a layer stands straight and fills the frame at `time`.
    pub fn covers_frame_at(&self, id: &str, time: f64) -> Result<bool, BlocksError> {
        let state = self.state_at(id, time)?;
        let turns = [
            Some(state.rotation),
            state.rotate_x,
            state.rotate_y,
            Some(state.skew_x),
            state.skew_y,
        ];
        if turns.iter().flatten().any(|turn| *turn != 0.0) {
            return Ok(false);
        }
        // Scaled about its anchor when it has one.
        let [across, down] = state.anchor.unwrap_or([50.0, 50.0]);
        let width = state.width * state.scale_x.abs();
        let height = state.height * state.scale_y.abs();
        let area = RectBox::new(
            state.x + (state.width - width) * across / 100.0,
            state.y + (state.height - height) * down / 100.0,
            width,
            height,
        );
        Ok(frame_share(area, self.frame) > COVERS)
    }
}

/// The box a layer in this state covers, its scale about its center applied.
pub(crate) fn drawn_box(state: &Layer) -> RectBox {
    let width = state.width * state.scale_x.abs();
    let height = state.height * state.scale_y.abs();
    RectBox::new(
        state.x + (state.width - width) / 2.0,
        state.y + (state.height - height) / 2.0,
        width,
        height,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::moves::fields::read_input;
    use crate::scene::moves::{run_named, sheet_named};
    use crate::scene::style::style_with;
    use crate::scene::values::{create_layer, object};
    use serde_json::json;

    fn two_shot_scene() -> MoveScene {
        let shot_a = create_layer(
            LayerType::Image,
            json!({
                "id": "shot-a",
                "name": "shot-a",
                "src": "/api/media/shot-a.png",
                "x": 0.0,
                "y": 0.0,
                "width": 1920.0,
                "height": 1080.0
            }),
        );
        let shot_b = create_layer(
            LayerType::Image,
            json!({
                "id": "shot-b",
                "name": "shot-b",
                "src": "/api/media/shot-b.png",
                "x": 0.0,
                "y": 0.0,
                "width": 1920.0,
                "height": 1080.0
            }),
        );
        MoveScene {
            width: 1920.0,
            height: 1080.0,
            duration: 6.0,
            layers: vec![shot_b, shot_a],
            moves: Vec::new(),
        }
    }

    #[test]
    fn align_defaults_to_land_for_beat_cued_moves_and_transitions() {
        assert_eq!(Align::default(), Align::Land);

        let whip = sheet_named("whip-pan").expect("whip-pan sheet");
        let overexpose = sheet_named("overexpose").expect("overexpose sheet");
        let empty = Facts::default();

        // Transitions with a landing point default to Land even at a numeric `at`.
        assert_eq!(Align::default_for(whip, Some("2.0"), &empty), Align::Land);
        // Beat/cue-anchored moves default to Land.
        assert_eq!(
            Align::default_for(overexpose, Some("beat:4"), &empty),
            Align::Land
        );
        assert_eq!(
            Align::default_for(overexpose, Some("cue:drop-1"), &empty),
            Align::Land
        );
        // Explicit `align: "start"` overrides the default.
        assert_eq!(
            Align::resolve(Some("start"), whip, Some("beat:4"), &empty).unwrap(),
            Align::Start
        );
        assert_eq!(
            Align::resolve(None, whip, Some("beat:4"), &empty).unwrap(),
            Align::Land
        );
    }

    #[test]
    fn beat_cued_whip_pan_and_overexpose_land_peak_on_exact_beat() {
        let scene = two_shot_scene();
        let frame = Frame {
            width: scene.width,
            height: scene.height,
        };
        let style = style_with("crisp", None, frame, None, None).unwrap();
        let fonts = FontRegistry::new();
        let media = |name: &str| {
            Ok(Media {
                id: name.to_string(),
                src: format!("/api/media/{name}.png"),
                width: 1920.0,
                height: 1080.0,
                ..Default::default()
            })
        };
        let beat_time = 2.0;
        let facts = Facts {
            bpm: Some(120.0),
            ..Default::default()
        };

        // 1. whip-pan (dur = 0.5s, landing share = 0.5): peak/cut must land at beat_time = 2.0s.
        let whip_sheet = sheet_named("whip-pan").unwrap();
        let whip_align = Align::resolve(None, whip_sheet, Some("beat:4"), &facts).unwrap();
        assert_eq!(whip_align, Align::Land);
        let whip_in = read_input(
            whip_sheet,
            &object(json!({ "from": "shot-a", "to": "shot-b", "direction": "left" })),
        )
        .unwrap();
        let whip = run_named(
            "whip-pan",
            &MoveOptions {
                id: "whip-1",
                input: &whip_in,
                scene: &scene,
                style: &style,
                fonts: &fonts,
                start: beat_time,
                align: whip_align,
                dur: Some(0.5),
                media: &media,
                logo: None,
                reduced: false,
                seed: 1.0,
                brand_fonts: false,
                fps: 30.0,
                facts: &facts,
            },
        )
        .expect("run whip-pan");
        let landed = whip.landing.expect("whip-pan landing metadata");
        assert!((landed.at - beat_time).abs() < 1e-6);
        assert!((whip.start + landed.offset - beat_time).abs() < 1e-6);
        assert!(
            whip.start < beat_time && whip.end > beat_time,
            "whip-pan must start before beat ({}) and peak on beat ({beat_time}), got {}..{}",
            beat_time,
            whip.start,
            whip.end
        );

        // 2. overexpose (dur = 0.4s, peak = 0.3 -> offset = 0.12s): peak lands on beat_time = 2.0s.
        let flash_sheet = sheet_named("overexpose").unwrap();
        let flash_align = Align::resolve(None, flash_sheet, Some("cue:drop-1"), &facts).unwrap();
        assert_eq!(flash_align, Align::Land);
        let flash_in = read_input(flash_sheet, &object(json!({ "layer": "shot-a" }))).unwrap();
        let flash = run_named(
            "overexpose",
            &MoveOptions {
                id: "flash-1",
                input: &flash_in,
                scene: &scene,
                style: &style,
                fonts: &fonts,
                start: beat_time,
                align: flash_align,
                dur: Some(0.4),
                media: &media,
                logo: None,
                reduced: false,
                seed: 1.0,
                brand_fonts: false,
                fps: 30.0,
                facts: &facts,
            },
        )
        .expect("run overexpose");
        let flash_landed = flash.landing.expect("overexpose landing metadata");
        assert!((flash_landed.at - beat_time).abs() < 1e-6);
        assert!(
            (flash.start + flash_landed.offset - beat_time).abs() < 1e-6,
            "overexpose peak must land on exact beat frame: start={} offset={} beat={beat_time}",
            flash.start,
            flash_landed.offset
        );
        assert!((flash.start - 1.88).abs() < 1e-3);
    }

    /// `kit::effect` panics on a setting the look's effect does not have.
    #[test]
    fn a_hit_gives_each_particle_look_only_the_settings_it_has() {
        let scene = two_shot_scene();
        let frame = Frame {
            width: scene.width,
            height: scene.height,
        };
        let style = style_with("crisp", None, frame, None, None).unwrap();
        let fonts = FontRegistry::new();
        let no_media = |name: &str| Err(BlocksError::Recipe(format!("no picture named {name}")));
        let face = json!({ "t": 1.0, "faces": [[0.5, 0.2, 0.2, 0.3]] });
        let facts = Facts {
            subjects: [("shot-a".to_string(), vec![face])].into_iter().collect(),
            cue: Some(json!({ "at": 1, "cues": [], "events": [] })),
            ..Default::default()
        };
        for look in ["sparks", "dust", "embers", "snow", "bokeh"] {
            let fields = json!({ "layer": "shot-a", "kind": "hit", "parts": ["particles"], "particles": look });
            let sheet = sheet_named("impact-accent").unwrap();
            let made = run_named(
                "impact-accent",
                &MoveOptions {
                    id: "hit",
                    input: &read_input(sheet, &object(fields)).unwrap(),
                    scene: &scene,
                    style: &style,
                    fonts: &fonts,
                    start: 1.0,
                    align: Align::Start,
                    dur: None,
                    media: &no_media,
                    logo: None,
                    reduced: false,
                    seed: 1.0,
                    brand_fonts: false,
                    fps: 30.0,
                    facts: &facts,
                },
            )
            .unwrap();
            let layers = made
                .added
                .iter()
                .map(|(layer, _)| json!(layer["animations"]));
            let drawn = layers.filter(|list| list.to_string().contains(&format!("\"{look}\"")));
            assert_eq!(drawn.count(), 1, "{look}");
        }
    }
}
