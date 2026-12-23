//! compose: a whole scene from a format, a look, a brand and a list of beats, each beat one
//! recipe. Beats get the time their copy needs (or the `dur` given); a total `duration` stretches
//! them to fill it, key beats more than the rest. Each beat's layers enter 0.2 s after the beat
//! starts, drift slowly while they are read and leave as it ends; the last beat stays to the end.
use super::backdrop::backdrop_layers;
use super::build::{Context, Logo, Seeded};
use super::recipes::recipe_of;
use super::runner::{Definition, FindMedia, Made, RunOptions, run, settings_from, without_retired};
use super::style::{ALL_LOOK_NAMES, FEELS, Faces, Frame, Style, look_for_seed, style_with};
use super::transitions::{
    Boundary, TRANSITIONS, apply_transition, is_optical_transition, optical_overlap_seconds,
    transition_names,
};
use super::values::{Fields, Object, round, whole};
use crate::BlocksError;
use crate::formats::parse_format;
use kino_schema::{Cue, FrameRate, Rhythm};
use kino_text::FontRegistry;
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(crate) const ENTER_DELAY: f64 = 0.2;
/// Seconds an agent's own transition program takes when it gives none.
pub const PROGRAM_CHANGE: f64 = 0.8;
pub(crate) const MAX_BEATS: usize = 12;
pub(crate) const COMPOSITION_TYPES: [&str; 6] =
    ["promo", "ad", "clip", "explainer", "sting", "other"];
const COMPOSITION_KEYS: [&str; 11] = [
    "format", "fps", "duration", "look", "brand", "feel", "type", "seed", "beats", "rhythm", "cues",
];
const BEAT_KEYS: [&str; 13] = [
    "recipe",
    "dur",
    "copy",
    "media",
    "slot",
    "transition",
    "program",
    "id",
    "seed",
    "align",
    "enter",
    "hero",
    "region",
];
// Beats that carry the message get more of any spare time than openers and closers.
const KEY_BEATS: [&str; 14] = [
    "headline-reveal",
    "device-slide",
    "feature-callout",
    "screen-detail",
    "price-pop",
    "hook-slam",
    "tip-card",
    "step-list",
    "diagram-build",
    "bar-chart-grow",
    "line-chart-draw",
    "number-counter",
    "word-stack",
    "split-reveal",
];
// Recipes recognized as logo openers or full-frame hero visuals when selecting a hero beat.
const LOGO_RECIPES: [&str; 3] = ["logo-sting", "logo-build", "wordmark-type"];
const HERO_RECIPES: [&str; 2] = ["device-slide", "screen-detail"];
// A promo's message beat starts by this, so its headline is readable within 5 s.
const MESSAGE_AT: f64 = 4.2;

fn refuse<T>(message: impl Into<String>) -> Result<T, BlocksError> {
    Err(BlocksError::Recipe(message.into()))
}

fn given<'a>(raw: &'a Object, key: &str) -> Option<&'a Value> {
    raw.get(key).filter(|value| !value.is_null())
}

fn one_of(value: &Value, names: &[&str]) -> bool {
    value.as_str().is_some_and(|name| names.contains(&name))
}

fn is_seed(value: &Value) -> bool {
    let seed = value.as_f64().unwrap_or(0.0);
    seed.fract() == 0.0 && (1.0..=1e6).contains(&seed)
}

fn between(value: &Value, low: f64, high: f64) -> bool {
    value
        .as_f64()
        .is_some_and(|number| (low..=high).contains(&number))
}

fn is_id(value: &Value) -> bool {
    value.as_str().is_some_and(|id| {
        (1..=48).contains(&id.len())
            && id.starts_with(|letter: char| letter.is_ascii_alphanumeric())
            && id
                .chars()
                .all(|letter| letter.is_ascii_alphanumeric() || matches!(letter, '-' | '_'))
    })
}

/// How long a beat's own GPU program changes from the beat before, when its transition is one.
fn change_seconds(transition: &Value) -> Option<f64> {
    let transition = transition.as_object()?;
    let given = transition.get("duration").and_then(Value::as_f64);
    Some(given.unwrap_or(PROGRAM_CHANGE))
}

/// The shape of an agent's own GPU program on a beat. Whether its code compiles is the caller's to
/// say: this crate does not run programs.
fn check_program(program: &Value, place: &str, keys: &[&str]) -> Result<(), BlocksError> {
    let shape = format!("{place} is {{{}}}", keys.join(", "));
    let Some(fields) = program.as_object() else {
        return refuse(format!("{shape}."));
    };
    if let Some(key) = fields.keys().find(|key| !keys.contains(&key.as_str())) {
        return refuse(format!("{shape}; it has no field \"{key}\"."));
    }
    if !given(fields, "code")
        .is_some_and(|code| code.as_str().is_some_and(|c| !c.trim().is_empty()))
    {
        return refuse(format!("{place} needs code: the WGSL text of the program."));
    }
    for key in ["params", "inputs", "models"] {
        if given(fields, key).is_some_and(|value| !value.is_object()) {
            return refuse(format!("{place} {key} is an object of names and values."));
        }
    }
    if given(fields, "start").is_some_and(|start| !between(start, 0.0, 600.0)) {
        return refuse(format!("{place} start is seconds after the beat begins."));
    }
    if given(fields, "duration").is_some_and(|length| !between(length, 0.05, 600.0)) {
        return refuse(format!("{place} duration is seconds, 0.05 or more."));
    }
    Ok(())
}

fn read_beat(raw: &Value, index: usize, ids: &mut BTreeSet<String>) -> Result<Value, BlocksError> {
    let place = format!("beat {}", index + 1);
    let Some(beat) = raw.as_object() else {
        return refuse(format!("{place} must be {{recipe, copy, …}}."));
    };
    let Some(name) = beat.get("recipe").and_then(Value::as_str) else {
        return refuse(format!(
            "{place} needs recipe (library {{topic:\"blocks\"}} lists them)."
        ));
    };
    let definition = recipe_of(name)?;
    let copy_keys: Vec<&str> = definition.copy.iter().map(|field| field.key).collect();
    for key in beat.keys() {
        if !BEAT_KEYS.contains(&key.as_str()) && !copy_keys.contains(&key.as_str()) {
            let copy_keys = if copy_keys.is_empty() {
                "none".to_string()
            } else {
                copy_keys.join(", ")
            };
            return refuse(format!(
                "{place} ({name}) has no field \"{key}\". Beat fields: {}, or its copy fields: {copy_keys}.",
                BEAT_KEYS.join(", ")
            ));
        }
    }
    if given(beat, "dur").is_some_and(|dur| !between(dur, 0.5, 120.0)) {
        return refuse(format!("{place} dur is seconds from 0.5 to 120."));
    }
    if let Some(transition) = given(beat, "transition") {
        if transition.is_object() {
            let place = format!("{place} transition");
            if transition["type"] != "program" {
                return refuse(format!(
                    "{place} as an object is {{type:\"program\", code, params, duration}}."
                ));
            }
            check_program(
                transition,
                &place,
                &["type", "code", "params", "models", "data", "duration"],
            )?;
        } else if !one_of(transition, &TRANSITIONS.map(|(name, _)| name)) {
            return refuse(format!(
                "{place} transition must be {{type:\"program\", code}} or one of {}.",
                transition_names()
            ));
        }
        if index == 0 {
            return refuse("The first beat has nothing to change from, so it takes no transition.");
        }
    }
    if let Some(program) = given(beat, "program") {
        let keys = [
            "code", "params", "inputs", "models", "data", "start", "duration",
        ];
        check_program(program, &format!("{place} program"), &keys)?;
    }
    if let Some(id) = given(beat, "id") {
        if !is_id(id) {
            return refuse(format!(
                "{place} id must be 1 to 48 letters, digits, dashes or underscores."
            ));
        }
        let id = id.as_str().unwrap_or_default();
        if !ids.insert(id.to_string()) {
            return refuse(format!("{place} repeats the id {id}."));
        }
    }
    if given(beat, "seed").is_some_and(|seed| !is_seed(seed)) {
        return refuse(format!("{place} seed is a whole number from 1 to 1000000."));
    }
    // Reading the copy now gives each problem its beat number.
    settings_from(definition, beat)
        .map_err(|error| BlocksError::Recipe(format!("{place}: {error}")))?;
    Ok(raw.clone())
}

/// Checks a composition and fills in its defaults, with a plain message for each problem. No look
/// given: the seed picks one.
pub fn read_composition(raw: &Object) -> Result<Object, BlocksError> {
    if let Some(key) = raw
        .keys()
        .find(|key| !COMPOSITION_KEYS.contains(&key.as_str()))
    {
        return refuse(format!(
            "compose has no field \"{key}\". Fields: {}.",
            COMPOSITION_KEYS.join(", ")
        ));
    }
    let format = match given(raw, "format") {
        None => parse_format(None)?,
        Some(format) => parse_format(format.as_str()).map_err(|_| {
            let format = format.as_str().unwrap_or("");
            BlocksError::Recipe(format!("Unknown format \"{format}\". Use 1920x1080, 1080x1920, 1080x1080, 1080x1350, 16:9, 9:16, 1:1, 4:5, or any WxH from 64 to 4096."))
        })?,
    };
    let fps = match given(raw, "fps") {
        None => Some(FrameRate::FPS_30),
        Some(fps) => FrameRate::from_value(fps).filter(|fps| fps.is_standard()),
    };
    let Some(fps) = fps else {
        let rates = FrameRate::STANDARD.map(|fps| round(fps.as_f64()).to_string());
        return refuse(format!("fps must be one of {}.", rates.join(", ")));
    };
    let auto = json!("auto");
    let duration = given(raw, "duration").unwrap_or(&auto);
    if *duration != auto && !between(duration, 1.0, 600.0) {
        return refuse("duration is seconds from 1 to 600, or \"auto\" (the time the beats need).");
    }
    let seed = given(raw, "seed").cloned().unwrap_or_else(|| json!(1));
    let look = match given(raw, "look") {
        None => json!(look_for_seed(seed.as_f64().unwrap_or(1.0))),
        Some(look) => look.clone(),
    };
    if !one_of(&look, &ALL_LOOK_NAMES) {
        let name = look.as_str().unwrap_or("");
        return refuse(format!(
            "Unknown look \"{name}\". Looks: {}.",
            ALL_LOOK_NAMES.join(", ")
        ));
    }
    if given(raw, "feel").is_some_and(|feel| !one_of(feel, &FEELS)) {
        return refuse(format!("feel must be one of {}.", FEELS.join(", ")));
    }
    if given(raw, "type").is_some_and(|kind| !one_of(kind, &COMPOSITION_TYPES)) {
        return refuse(format!(
            "type must be one of {}.",
            COMPOSITION_TYPES.join(", ")
        ));
    }
    if !is_seed(&seed) {
        return refuse("seed is a whole number from 1 to 1000000.");
    }
    if given(raw, "brand").is_some_and(|brand| !brand.is_string()) {
        return refuse("brand is the name of a brand kit (set_brand makes one).");
    }
    let beats = raw.get("beats").and_then(Value::as_array);
    let Some(beats) = beats.filter(|beats| (1..=MAX_BEATS).contains(&beats.len())) else {
        return refuse(format!(
            "beats must be a list of 1 to {MAX_BEATS} beats, each {{recipe, copy, …}}."
        ));
    };
    let mut ids = BTreeSet::new();
    let beats = beats
        .iter()
        .enumerate()
        .map(|(index, beat)| read_beat(beat, index, &mut ids))
        .collect::<Result<Vec<_>, _>>()?;
    let mut read = Object::new();
    read.put("format", format.id);
    read.put("fps", fps.as_f64());
    read.put("duration", duration.clone());
    read.put("look", look);
    for key in ["brand", "feel", "type", "rhythm", "cues"] {
        if let Some(value) = given(raw, key).filter(|value| *value != "") {
            read.put(key, value.clone());
        }
    }
    read.put("seed", seed);
    read.put("beats", beats);
    Ok(read)
}

/// What a composition is built with.
pub struct ComposeOptions<'a> {
    pub fonts: &'a FontRegistry,
    pub media: &'a FindMedia<'a>,
    /// The brand kit and its prepared fonts.
    pub brand: Option<&'a Value>,
    pub faces: Option<Faces>,
    pub logo: Option<Logo>,
    /// The background layers are named after this.
    pub scene_id: &'a str,
    /// Layer and animation IDs used elsewhere in the project.
    pub taken: BTreeSet<String>,
    /// Added to every beat's ID ("-v2" for a variant).
    pub suffix: &'a str,
    /// Lets a beat's own ID take a number when it is taken (for copies).
    pub renumber: bool,
    pub reduced: bool,
    /// Roles of the agent's own layers kept in the scene: a logo or hero there counts.
    pub own_roles: BTreeSet<String>,
}

/// One beat as it was timed.
#[derive(Debug, Clone, PartialEq)]
pub struct TimedBeat {
    pub id: String,
    pub recipe: &'static str,
    pub start: f64,
    pub end: f64,
    pub needs: f64,
}

/// A composed scene. `composition` is what was asked with every beat's ID, so making the scene
/// again keeps every layer's ID.
#[derive(Debug, Clone)]
pub struct Composed {
    pub style: Style,
    pub duration: f64,
    pub background: String,
    pub layers: Vec<Object>,
    pub assertions: Vec<Value>,
    pub beats: Vec<TimedBeat>,
    pub composition: Object,
    pub notes: Vec<String>,
}

/// A beat after the first pass: its ID and the time it needs.
struct Entry<'a> {
    beat: &'a Object,
    definition: &'static Definition,
    settings: Object,
    id: String,
    dur: Option<f64>,
    needs: f64,
    comfortable: f64,
    least: f64,
    headline: bool,
}

impl Entry<'_> {
    fn named(&self, names: &[&str]) -> bool {
        names.contains(&self.definition.name)
    }
    fn transition(&self) -> Option<&str> {
        self.beat.get("transition").and_then(Value::as_str)
    }
}

// The IDs of these layers and their animations.
fn ids_of(layers: &[Object]) -> impl Iterator<Item = &str> {
    layers.iter().flat_map(|layer| {
        let list = layer.get("animations").and_then(Value::as_array);
        let animations = list.into_iter().flatten();
        std::iter::once(layer.string("id"))
            .chain(animations.filter_map(|animation| animation["id"].as_str()))
    })
}

// The first free ID for a beat: its own (with the suffix) when free, else a numbered one. An ID
// the agent chose that is taken is refused.
fn free_id(
    base: &str,
    chosen: bool,
    options: &ComposeOptions,
    taken: &BTreeSet<String>,
    probe: &dyn Fn(&str) -> Result<Made, BlocksError>,
) -> Result<(String, Made), BlocksError> {
    for number in 1..200 {
        let count = if number == 1 {
            String::new()
        } else {
            format!("-{number}")
        };
        let id = format!("{base}{count}{}", options.suffix);
        let made = probe(&id)?;
        if !ids_of(&made.layers).any(|id| taken.contains(id)) {
            return Ok((id, made));
        }
        if chosen && !options.renumber {
            return refuse(format!(
                "id {id} is already used in this project; choose another."
            ));
        }
    }
    refuse(format!("No free ID for {base}."))
}

// In a promo or ad, the beat that carries the message: the first with a headline, or else the
// first after the logo beats. The beats before it are kept short, so it arrives within 5 s.
fn message_beat(entries: &[Entry], promo: bool) -> usize {
    if !promo {
        return 0;
    }
    let headline = entries.iter().position(|entry| entry.headline);
    headline
        .or_else(|| entries.iter().position(|entry| !entry.named(&LOGO_RECIPES)))
        .unwrap_or(0)
}

// Spreads `extra` seconds over the beats without a fixed `dur`, by weight. Beats before the
// message beat get none.
fn stretch(lengths: &mut [f64], entries: &[Entry], extra: f64, message: usize) {
    let mut pool: Vec<usize> = (message..entries.len())
        .filter(|index| entries[*index].dur.is_none())
        .collect();
    if pool.is_empty() {
        pool.push(entries.len() - 1);
    }
    let weights: Vec<f64> = pool
        .iter()
        .map(|index| {
            let key = entries[*index].named(&KEY_BEATS);
            lengths[*index] * if key { 1.6 } else { 1.0 }
        })
        .collect();
    let total: f64 = weights.iter().sum();
    for (index, weight) in pool.into_iter().zip(weights) {
        lengths[index] += extra * weight / total;
    }
}

fn sum(lengths: &[f64]) -> f64 {
    round(lengths.iter().sum())
}

/// Optional musical timing context used to snap composed beat boundaries and entrances.
#[derive(Debug, Clone, Default)]
pub struct ComposeTiming<'a> {
    pub rhythm: Option<&'a Rhythm>,
    pub cues: &'a [Cue],
}

/// Collect sorted musical hit timestamps inside `(0, duration)` from cues and rhythm grid.
fn musical_hits(duration: f64, rhythm: Option<&Rhythm>, cues: &[Cue]) -> (Vec<f64>, Vec<f64>) {
    let mut cue_times: Vec<f64> = cues
        .iter()
        .map(|c| c.time)
        .filter(|t| t.is_finite() && *t > 0.0 && *t < duration)
        .collect();
    cue_times.sort_by(f64::total_cmp);
    cue_times.dedup_by(|a, b| (*a - *b).abs() < 0.02);

    let mut beat_times: Vec<f64> = Vec::new();
    if let Some(r) = rhythm
        && r.bpm.is_finite()
        && r.bpm > 0.0
    {
        let step = 60.0 / r.bpm;
        let offset = if r.offset.is_finite() { r.offset } else { 0.0 };
        let mut t = offset;
        while t < 0.0 {
            t += step;
        }
        let max_beats = ((duration / step).ceil() as usize).min(2048);
        for _ in 0..max_beats {
            if t >= duration {
                break;
            }
            if t > 0.0 {
                beat_times.push(round(t));
            }
            t += step;
        }
    }
    (cue_times, beat_times)
}

/// Snap interior beat boundaries and compute per-beat entrance delays aligned to musical hits.
///
/// Prefers explicit cue timestamps (within 0.45 s), then beat grid hits (within 0.35 s),
/// keeping every beat above a safe minimum duration so copy remains readable.
pub(crate) fn snap_bounds_to_hits(
    bounds: &mut [f64],
    duration: f64,
    rhythm: Option<&Rhythm>,
    cues: &[Cue],
    fps: f64,
    leasts: &[f64],
) -> Vec<f64> {
    let n = bounds.len().saturating_sub(1);
    if n == 0 || (rhythm.is_none() && cues.is_empty()) {
        return vec![ENTER_DELAY; n];
    }
    let to_frame = |time: f64| round(whole(time * fps) / fps);
    let (cue_times, beat_times) = musical_hits(duration, rhythm, cues);

    let nearest_within = |list: &[f64], target: f64, max_dist: f64| -> Option<f64> {
        list.iter()
            .copied()
            .filter(|t| (*t - target).abs() <= max_dist)
            .min_by(|a, b| (*a - target).abs().total_cmp(&(*b - target).abs()))
    };

    for i in 1..n {
        let prev = bounds[i - 1];
        let cur = bounds[i];
        let next = bounds[i + 1];
        let min_prev = leasts.get(i - 1).copied().unwrap_or(0.4);
        let min_cur = leasts.get(i).copied().unwrap_or(0.4);
        let lo = prev + min_prev.max(0.4);
        let hi = next - min_cur.max(0.4);
        if hi <= lo {
            continue;
        }
        let snapped = nearest_within(&cue_times, cur, 0.45)
            .or_else(|| nearest_within(&beat_times, cur, 0.35));
        if let Some(hit) = snapped {
            let candidate = to_frame(hit);
            if candidate >= lo - 1e-6 && candidate <= hi + 1e-6 {
                bounds[i] = candidate;
            }
        }
    }

    let mut enter_delays = Vec::with_capacity(n);
    for i in 0..n {
        let start = bounds[i];
        let end = bounds[i + 1];
        let least = leasts.get(i).copied().unwrap_or(0.0);
        let slack = (end - start - least).max(0.0);
        let max_delay = (ENTER_DELAY + slack).min(0.35);
        let hit = cue_times
            .iter()
            .chain(beat_times.iter())
            .copied()
            .filter(|t| *t >= start - 0.01 && *t <= start + max_delay)
            .min_by(|a, b| (*a - start).abs().total_cmp(&(*b - start).abs()));
        let delay = match hit {
            Some(t) => round((t - start).clamp(0.0, max_delay)),
            None => ENTER_DELAY,
        };
        enter_delays.push(delay);
    }
    enter_delays
}

// How long each beat lasts: its dur, or the time for the recommended hold. A total duration
// stretches the beats to fill it; when the holds do not fit, auto-expands total duration
// (recording a clear note) instead of hard-refusing.
fn lengths_of(
    entries: &[Entry],
    promo: bool,
    fps: f64,
    total: Option<f64>,
    notes: &mut Vec<String>,
) -> (Vec<f64>, f64) {
    let message = message_beat(entries, promo);
    // The beats before the message beat share at most MESSAGE_AT s, each keeping at least its
    // reading time.
    let early = |index: usize| index < message && entries[index].dur.is_none();
    let (mut least, mut comfortable) = (0.0, 0.0);
    for (_, entry) in entries
        .iter()
        .enumerate()
        .filter(|(index, _)| early(*index))
    {
        least += entry.least;
        comfortable += entry.comfortable;
    }
    let share = if comfortable > least {
        ((MESSAGE_AT - least) / (comfortable - least)).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let mut lengths: Vec<f64> = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| match entry.dur {
            Some(dur) => dur,
            None if early(index) => {
                let length = entry.least + share * (entry.comfortable - entry.least);
                (length * fps + 1e-6).floor() / fps
            }
            None => entry.comfortable,
        })
        .collect();
    let Some(duration) = total else {
        let duration = sum(&lengths);
        return (lengths, duration);
    };
    if sum(&lengths) > duration + 1e-6 {
        lengths = entries
            .iter()
            .map(|entry| entry.dur.unwrap_or(entry.least))
            .collect();
    }
    let needed = sum(&lengths);
    if needed > duration + 1e-6 {
        let expanded = (needed * 100.0).ceil() / 100.0;
        notes.push(format!(
            "duration stretched from {duration} s to {expanded} s so every beat has time to enter, be read and leave"
        ));
        return (lengths, expanded);
    }
    if duration - needed > 1e-6 {
        stretch(&mut lengths, entries, duration - needed, message);
    }
    (lengths, duration)
}

// A promo with no hero beat: auto-promote the strongest media/callout/key beat as hero
// instead of hard-refusing.
fn hero_beat(beats: &[&Object]) -> Option<usize> {
    let is = |beat: &Object, names: &[&str]| names.contains(&beat.string("recipe"));
    let not_opted_out = |beat: &Object| beat.get("hero") != Some(&Value::Bool(false));
    let has_hero = beats.iter().any(|beat| {
        let chosen = beat.get("hero") == Some(&Value::Bool(true));
        chosen || (is(beat, &HERO_RECIPES) && given(beat, "media").is_some())
    });
    if has_hero {
        return None;
    }
    beats
        .iter()
        .position(|beat| is(beat, &["feature-callout"]) && given(beat, "hero").is_none())
        .or_else(|| {
            beats
                .iter()
                .position(|beat| is(beat, &HERO_RECIPES) && not_opted_out(beat))
        })
        .or_else(|| {
            beats
                .iter()
                .position(|beat| given(beat, "media").is_some() && not_opted_out(beat))
        })
        .or_else(|| {
            beats
                .iter()
                .position(|beat| is(beat, &KEY_BEATS) && not_opted_out(beat))
        })
        .or_else(|| {
            beats
                .iter()
                .position(|beat| !is(beat, &LOGO_RECIPES) && not_opted_out(beat))
        })
        .or((!beats.is_empty()).then_some(0))
}

// Promote the largest visual non-background layer in `layers` to `role: "hero"` when none exists.
fn promote_largest_layer_to_hero(layers: &mut [Object]) {
    if layers.iter().any(|l| l.string("role") == "hero") {
        return;
    }
    let candidate = layers
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            !matches!(l.string("role"), "background" | "decor" | "hero")
                && !l.string("type").eq("audio")
        })
        .max_by(|(_, a), (_, b)| {
            let area = |l: &Object| {
                let w = l.get("width").and_then(Value::as_f64).unwrap_or(0.0);
                let h = l.get("height").and_then(Value::as_f64).unwrap_or(0.0);
                w * h
            };
            area(a).total_cmp(&area(b))
        })
        .map(|(i, _)| i);
    if let Some(idx) = candidate {
        layers[idx].put("role", "hero");
    }
}

// The background's ID: the scene's, numbered when one of its layers is taken.
fn backdrop_of(
    style: &Style,
    duration: f64,
    options: &ComposeOptions,
    taken: &BTreeSet<String>,
) -> Vec<Object> {
    let mut number = 1;
    loop {
        let count = if number == 1 {
            String::new()
        } else {
            format!("-{number}")
        };
        let id = format!("{}-bg{count}{}", options.scene_id, options.suffix);
        let made = backdrop_layers(style, duration, &id, options.reduced);
        if !ids_of(&made).any(|id| taken.contains(id)) {
            return made;
        }
        number += 1;
    }
}

/// Builds the scene `input` asks for, reading optional `"rhythm"` / `"cues"` from `input`.
pub fn compose_scene(input: &Object, options: &ComposeOptions) -> Result<Composed, BlocksError> {
    let parsed_rhythm: Option<Rhythm> = input
        .get("rhythm")
        .filter(|v| !v.is_null())
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    let parsed_cues: Vec<Cue> = input
        .get("cues")
        .filter(|v| !v.is_null())
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    compose_scene_with_timing(
        input,
        options,
        ComposeTiming {
            rhythm: parsed_rhythm.as_ref(),
            cues: &parsed_cues,
        },
    )
}

/// Builds the scene `input` asks for with explicit musical timing (`rhythm` and `cues`).
pub(crate) fn compose_scene_with_timing(
    input: &Object,
    options: &ComposeOptions,
    timing: ComposeTiming<'_>,
) -> Result<Composed, BlocksError> {
    let composition = read_composition(input)?;
    let size = parse_format(Some(composition.string("format")))?;
    let frame = Frame {
        width: f64::from(size.width),
        height: f64::from(size.height),
    };
    let feel = composition.get("feel").and_then(Value::as_str);
    let look = composition.string("look");
    let style = style_with(look, options.brand, frame, options.faces.clone(), feel)?;
    let fps = composition.number("fps");
    let to_frame = |time: f64| round(whole(time * fps) / fps);
    let up_to_frame = |time: f64| round((time * fps - 1e-6).ceil() / fps);
    let kind = composition.string("type");
    let promo = matches!(kind, "promo" | "ad");
    let mut taken = options.taken.clone();
    let mut notes = Vec::new();
    let list = composition.get("beats").and_then(Value::as_array);
    let beats: Vec<&Object> = list
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .collect();
    let mut hero = None;
    if promo && !options.own_roles.contains("hero") {
        hero = hero_beat(&beats);
        if let Some(index) = hero {
            let recipe_name = beats[index].string("recipe");
            notes.push(format!(
                "beat {} ({recipe_name}) promoted to hero: a {kind} needs one layer covering 30% of the frame",
                index + 1
            ));
        }
    }
    let run_beat = |definition: &Definition, id: &str, settings: &Object, start, end, until| {
        run(
            definition,
            &RunOptions {
                id,
                settings,
                style: &style,
                fonts: options.fonts,
                start,
                end,
                hold_until: until,
                media: options.media,
                logo: options.logo.clone(),
                reduced: options.reduced,
                role: None,
                exits: true,
            },
        )
    };

    // First pass: an ID and the time each beat needs.
    let mut entries: Vec<Entry> = Vec::with_capacity(beats.len());
    let last = beats.len() - 1;
    for (index, beat) in beats.iter().enumerate() {
        let name = beat.string("recipe");
        let definition = recipe_of(name)?;
        let mut settings = settings_from(definition, beat)?;
        let seed = given(beat, "seed").cloned();
        let seed = seed.unwrap_or_else(|| json!(composition.number("seed") + index as f64));
        settings.put("seed", seed);
        if hero == Some(index) && name == "feature-callout" {
            settings.put("hero", true);
        }
        let failed = |message: String, least| BlocksError::Compose {
            message: format!("beat {} ({name}){message}", index + 1),
            beat: Some(index),
            least,
            needed: None,
        };
        let chosen = given(beat, "id").and_then(Value::as_str);
        let probe = |id: &str| run_beat(definition, id, &settings, 0.0, None, None);
        let (id, made) = free_id(
            chosen.unwrap_or(name),
            chosen.is_some(),
            options,
            &taken,
            &probe,
        )
        .map_err(|error| failed(format!(": {error}"), None))?;
        taken.extend(ids_of(&made.layers).map(str::to_string));
        if let Some(transition) = given(beat, "transition").and_then(Value::as_str)
            && !is_optical_transition(transition)
        {
            let bar = format!("{id}-{transition}-bar");
            taken.insert(format!("{bar}.sweep"));
            taken.insert(bar);
        }
        // The last beat stays to the end, so it needs no time to leave.
        let read = if index == last {
            made.staying
        } else {
            made.least
        };
        // A program's change also covers the end of the beat before, and nobody reads during one.
        let after = beats
            .get(index + 1)
            .and_then(|next| next.get("transition"))
            .and_then(change_seconds);
        let overlap_pad = given(beat, "transition")
            .and_then(Value::as_str)
            .map_or(0.0, optical_overlap_seconds)
            + (given(beat, "transition")
                .and_then(change_seconds)
                .unwrap_or(0.0)
                + after.unwrap_or(0.0))
                / 2.0;
        let least = up_to_frame(ENTER_DELAY + read + 0.1 + overlap_pad);
        let mut dur = given(beat, "dur").and_then(Value::as_f64);
        if let Some(given_dur) = dur.filter(|d| *d < least - 1e-6) {
            notes.push(format!(
                "beat {} ({name}) dur stretched from {given_dur} s to {least} s so it can enter, be read and leave",
                index + 1
            ));
            dur = Some(least);
        }
        entries.push(Entry {
            beat,
            definition,
            settings,
            id,
            dur,
            needs: made.needs,
            comfortable: up_to_frame(ENTER_DELAY + made.needs + 0.1),
            least,
            headline: made
                .layers
                .iter()
                .any(|layer| layer.string("role") == "headline"),
        });
    }

    let total = composition.get("duration").and_then(Value::as_f64);
    let (lengths, duration) = lengths_of(&entries, promo, fps, total, &mut notes);
    let duration = round(duration);
    let mut bounds = vec![0.0];
    for length in &lengths {
        bounds.push(to_frame(bounds[bounds.len() - 1] + length));
    }
    bounds[entries.len()] = duration;
    let leasts: Vec<f64> = entries.iter().map(|e| e.least).collect();
    let enter_delays = snap_bounds_to_hits(
        &mut bounds,
        duration,
        timing.rhythm,
        timing.cues,
        fps,
        &leasts,
    );

    // Second pass: the layers, timed in their beats.
    let mut groups: Vec<Vec<Object>> = Vec::with_capacity(entries.len());
    let mut assertions = Vec::new();
    let mut timed = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        let (start, end) = (bounds[index], bounds[index + 1]);
        // A program changes between two pictures, so the arriving one has to be there: it enters
        // early, unseen, and is nearly in place halfway through the change.
        let enter_delay = match entry.beat.get("transition").and_then(change_seconds) {
            Some(change) => (-change / 2.0 - ENTER_DELAY).max(-start),
            None => enter_delays.get(index).copied().unwrap_or(ENTER_DELAY),
        };
        let name = entry.definition.name;
        let mut made = run_beat(
            entry.definition,
            &entry.id,
            &entry.settings,
            start + enter_delay,
            (index != last).then_some(end),
            Some(duration),
        )?;
        if hero == Some(index) && name != "feature-callout" {
            promote_largest_layer_to_hero(&mut made.layers);
        }
        if let (Some(transition), Some(outgoing)) = (entry.transition(), groups.last_mut()) {
            let ctx = Context {
                recipe: name,
                style: &style,
                frame,
                fonts: options.fonts,
                reduced: options.reduced,
                logo: None,
                rng: Seeded::new(1.0),
                used: Default::default(),
            };
            let extra = apply_transition(
                transition,
                &ctx,
                Boundary {
                    outgoing,
                    incoming: &mut made.layers,
                    at: start,
                    id: &format!("{}-{transition}", entry.id),
                },
            )?;
            made.layers.extend(extra);
        }
        groups.push(made.layers);
        assertions.extend(made.assertions);
        for note in made.notes {
            notes.push(format!("beat {} ({name}): {note}", index + 1));
        }
        timed.push(TimedBeat {
            id: entry.id.clone(),
            recipe: name,
            start,
            end,
            needs: entry.needs,
        });
    }
    let mut layers = backdrop_of(&style, duration, options, &taken);
    layers.extend(groups.into_iter().flatten());
    let saved: Vec<Value> = entries
        .iter()
        .map(|entry| {
            let mut beat = without_retired(entry.definition, entry.beat);
            if let Some(Value::Object(copy)) = beat.get("copy") {
                let copy = without_retired(entry.definition, copy);
                beat.put("copy", copy);
            }
            beat.put("id", entry.id.as_str());
            Value::Object(beat)
        })
        .collect();
    let mut composition = composition;
    composition.put("beats", saved);
    Ok(Composed {
        duration,
        background: style.paint("bg").to_string(),
        style,
        layers,
        assertions,
        beats: timed,
        composition,
        notes,
    })
}
