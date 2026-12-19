//! Whole-video formats: a named video the agent fills with typed slots (text, lists, pictures or
//! recordings, a logo, music, a brand kit). Each is a plan for `compose`: a fixed frame, look, feel
//! and video type, and a list of beats with set lengths, transitions and named cues.
//! Port of `engine/blocks/videoFormats.js`.

use serde_json::{Value, json};

use kino_schema::{Cue, Rhythm};

use super::compose::Composed;
use super::style::{feel_for_seed, look_for_seed};
use super::values::{Object, length_of, object, round, round_to};
use crate::BlocksError;

/// What a slot takes. Counts and lengths are the fewest and the most.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SlotKind {
    Text(usize),
    List(usize, usize, usize),
    Media,
    MediaList(usize, usize),
    Number,
    Music,
    Brand,
}

#[derive(Debug, Clone, Copy)]
pub struct Slot {
    pub key: &'static str,
    pub kind: SlotKind,
    pub required: bool,
    pub hint: &'static str,
    /// Still accepted, but not drawn or listed.
    pub retired: bool,
}

const fn slot(key: &'static str, kind: SlotKind) -> Slot {
    Slot {
        key,
        kind,
        required: false,
        hint: "",
        retired: false,
    }
}

impl Slot {
    const fn must(self) -> Self {
        Self {
            required: true,
            ..self
        }
    }
    const fn hint(self, hint: &'static str) -> Self {
        Self { hint, ..self }
    }
}

use SlotKind::{Brand, List, Media, MediaList, Music, Number, Text};

/// Every format takes these.
const COMMON: [Slot; 4] = [
    slot("logo", Media).hint("logo picture (or give name)"),
    slot("name", Text(24)).hint("product or brand name; the wordmark when there is no logo"),
    slot("music", Music).hint("an imported song; plays under the whole video"),
    slot("brand", Brand).hint("a brand kit (set_brand); the only kit when left out"),
];
const CTA: Slot = slot("cta", Text(28)).must();
const SITE: Slot = slot("site", Text(48));

pub struct VideoFormat {
    pub name: &'static str,
    pub title: &'static str,
    pub aspects: &'static [&'static str],
    pub length: &'static str,
    pub look: &'static str,
    pub feel: &'static str,
    pub video_type: &'static str,
    pub about: &'static str,
    own: &'static [Slot],
    plan: fn(&Object) -> Result<Vec<Value>, String>,
    example: fn() -> Value,
}

impl VideoFormat {
    pub fn slots(&self) -> impl Iterator<Item = &'static Slot> {
        COMMON.iter().chain(self.own)
    }
    fn slot_names(&self) -> String {
        let names: Vec<&str> = self.slots().map(|slot| slot.key).collect();
        names.join(", ")
    }
}

fn given<'a>(slots: &'a Object, key: &str) -> Option<&'a Value> {
    slots.get(key).filter(|value| match value {
        Value::Null => false,
        Value::String(text) => !text.is_empty(),
        _ => true,
    })
}

fn list_of<'a>(slots: &'a Object, key: &str) -> &'a [Value] {
    slots
        .get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// `beat` with each of `fields` that has a value.
fn with(beat: Value, fields: &[(&str, Option<&Value>)]) -> Value {
    let mut beat = object(beat);
    for (key, value) in fields {
        if let Some(value) = value {
            beat.insert((*key).to_string(), (*value).clone());
        }
    }
    Value::Object(beat)
}

/// The opening logo beat: the picture, else the name as a wordmark.
fn opener(slots: &Object, dur: f64) -> Value {
    let beat = json!({ "recipe": "logo-sting", "dur": dur, "cue": "open" });
    match given(slots, "logo") {
        Some(logo) => with(beat, &[("media", Some(logo))]),
        None => with(beat, &[("text", given(slots, "name"))]),
    }
}

/// It ends over the video's own shot when it has one, not on a card.
fn ending(slots: &Object, dur: f64, shot: Option<&Value>) -> Value {
    with(
        json!({ "recipe": "cta-end", "dur": dur, "transition": "cut-on-motion", "cue": "outro" }),
        &[
            ("text", given(slots, "cta")),
            ("sub", given(slots, "site")),
            ("media", shot),
        ],
    )
}

fn product_launch(slots: &Object) -> Result<Vec<Value>, String> {
    let product = given(slots, "product");
    let price = given(slots, "price");
    let shots = list_of(slots, "shots");
    let mut beats = vec![
        opener(slots, 2.6),
        with(
            json!({ "recipe": "headline-reveal", "dur": 4.4, "cue": "headline" }),
            &[
                ("text", given(slots, "headline")),
                ("sub", given(slots, "sub")),
            ],
        ),
        with(
            json!({ "recipe": "device-slide", "dur": 5.5, "transition": "mask-wipe", "cue": "hero" }),
            &[("media", product)],
        ),
    ];
    for (index, feature) in list_of(slots, "features").iter().enumerate() {
        let dur = if price.is_some() { 3.6 } else { 4.6 };
        beats.push(with(
            json!({
                "recipe": "feature-callout", "text": feature, "dur": dur, "transition": "push",
                "cue": format!("feature-{}", index + 1),
            }),
            &[("media", shots.get(index))],
        ));
    }
    if let Some(price) = price {
        beats.push(json!({
            "recipe": "price-pop", "price": price, "text": "Launch price", "dur": 3.2,
            "transition": "push", "cue": "price",
        }));
    }
    beats.push(ending(slots, 3.5, product));
    Ok(beats)
}

fn app_demo(slots: &Object) -> Result<Vec<Value>, String> {
    let (recordings, steps) = (list_of(slots, "recordings"), list_of(slots, "steps"));
    if steps.len() != recordings.len() {
        return Err(format!(
            "app-demo needs one step for each recording: {} recordings, {} steps.",
            recordings.len(),
            steps.len()
        ));
    }
    let mut beats = vec![
        opener(slots, 2.6),
        with(
            json!({ "recipe": "headline-reveal", "dur": 3.4, "cue": "headline" }),
            &[("text", given(slots, "headline"))],
        ),
    ];
    let push = json!("push");
    for (index, (recording, step)) in recordings.iter().zip(steps).enumerate() {
        beats.push(with(
            json!({
                "recipe": "device-slide", "media": recording, "text": step, "dur": 4.2,
                "cue": format!("step-{}", index + 1),
            }),
            &[("transition", (index > 0).then_some(&push))],
        ));
    }
    beats.push(ending(slots, 3.2, recordings.last()));
    Ok(beats)
}

fn social_promo(slots: &Object) -> Result<Vec<Value>, String> {
    let product = given(slots, "product");
    let offer = given(slots, "offer");
    let cut = json!("cut-on-motion");
    let mut beats = vec![
        with(
            json!({ "recipe": "hook-slam", "dur": 2.6, "cue": "hook" }),
            &[("text", given(slots, "hook"))],
        ),
        with(opener(slots, 2.4), &[("transition", Some(&cut))]),
        with(
            json!({ "recipe": "device-slide", "dur": 3.6, "transition": "mask-wipe", "cue": "hero" }),
            &[("media", product)],
        ),
        with(
            json!({
                "recipe": "word-stack", "dur": if offer.is_some() { 2.2 } else { 3.0 },
                "transition": "push", "cue": "words",
            }),
            &[("words", given(slots, "words"))],
        ),
    ];
    if let Some(offer) = offer {
        beats.push(json!({
            "recipe": "price-pop", "price": offer, "dur": 2.0, "transition": "push", "cue": "offer",
        }));
    }
    let used: f64 = beats.iter().filter_map(|beat| beat["dur"].as_f64()).sum();
    beats.push(ending(slots, round_to(15.0 - used, 2), product));
    Ok(beats)
}

fn feature_announcement(slots: &Object) -> Result<Vec<Value>, String> {
    let shot = given(slots, "shot");
    let mut beats = vec![
        opener(slots, 2.6),
        with(
            json!({ "recipe": "headline-reveal", "dur": 3.6, "cue": "headline" }),
            &[
                ("text", given(slots, "feature")),
                ("sub", given(slots, "detail")),
            ],
        ),
        with(
            json!({ "recipe": "device-slide", "dur": 5.0, "transition": "mask-wipe", "cue": "hero" }),
            &[("media", shot)],
        ),
    ];
    if !list_of(slots, "benefits").is_empty() {
        beats.push(json!({
            "recipe": "step-list", "items": slots["benefits"], "dur": 4.0, "transition": "push",
            "cue": "benefits",
        }));
    }
    beats.push(ending(slots, 3.4, shot));
    Ok(beats)
}

fn testimonial(slots: &Object) -> Result<Vec<Value>, String> {
    let quote = slots.get("quote").and_then(Value::as_str).unwrap_or("");
    let mut beats = vec![
        opener(slots, 2.6),
        with(
            json!({
                "recipe": "headline-reveal", "text": format!("\u{201c}{quote}\u{201d}"),
                "dur": 5.5, "cue": "quote",
            }),
            &[("sub", given(slots, "person"))],
        ),
    ];
    if let Some(number) = given(slots, "number") {
        beats.push(with(
            json!({
                "recipe": "number-counter", "value": number, "dur": 3.2, "transition": "push",
                "cue": "number",
            }),
            &[
                ("label", given(slots, "number_label")),
                ("suffix", given(slots, "number_suffix")),
            ],
        ));
    }
    beats.push(ending(slots, 3.2, given(slots, "picture")));
    Ok(beats)
}

pub static VIDEO_FORMATS: [VideoFormat; 5] = [
    VideoFormat {
        name: "product-launch",
        title: "Product launch film",
        aspects: &["16:9"],
        length: "30 s",
        look: "editorial",
        feel: "smooth",
        video_type: "promo",
        about: "logo, headline, one 5.5 s hero hold on the product, 3 feature cards, price, end card",
        own: &[
            slot("headline", Text(70)).must(),
            slot("sub", Text(110)),
            slot("product", Media)
                .must()
                .hint("product picture or screenshot"),
            slot("features", List(3, 3, 40)).must(),
            slot("shots", MediaList(0, 3)).hint("a picture for each feature"),
            slot("price", Text(16)),
            CTA,
            SITE,
        ],
        plan: product_launch,
        example: || json!({ "name": "Orbit", "headline": "Plan the week in one view", "sub": "Shared calendars for busy teams", "product": "product.png", "features": ["Smart scheduling", "One shared link", "Focus hours"], "price": "$29", "cta": "Try Orbit free", "site": "orbit.app" }),
    },
    VideoFormat {
        name: "app-demo",
        title: "App demo from screens",
        aspects: &["16:9", "9:16"],
        length: "14 s, plus 4.2 s a step",
        look: "crisp",
        feel: "smooth",
        video_type: "promo",
        about: "logo, what the app does, one step per recording (each on screen 4.2 s, readable), end card",
        own: &[
            slot("headline", Text(70)).must(),
            slot("recordings", MediaList(1, 3))
                .must()
                .hint("screen recordings or screenshots, one per step"),
            slot("steps", List(1, 3, 60))
                .must()
                .hint("one caption per recording"),
            CTA,
            SITE,
        ],
        plan: app_demo,
        example: || json!({ "name": "Orbit", "headline": "Book a meeting in 10 seconds", "recordings": ["calendar.png", "invite.png"], "steps": ["Pick a free slot", "Send one link"], "cta": "Get Orbit", "site": "orbit.app" }),
    },
    VideoFormat {
        name: "social-promo",
        title: "Social promo, vertical",
        aspects: &["9:16"],
        length: "15 to 17 s (the copy decides)",
        look: "bold",
        feel: "snappy",
        video_type: "promo",
        about: "hook first, logo, 4 s product hero, quick word run, offer, end card",
        own: &[
            slot("hook", Text(40)).must(),
            slot("product", Media)
                .must()
                .hint("product picture or screenshot"),
            slot("words", List(2, 4, 16))
                .must()
                .hint("short benefit words, one beat each"),
            slot("offer", Text(16)).hint("a price or a discount, such as -20%"),
            CTA,
            SITE,
        ],
        plan: social_promo,
        example: || json!({ "name": "Orbit", "hook": "Stop double-booking", "product": "product.png", "words": ["Plan", "Focus", "Ship"], "offer": "-20%", "cta": "Try Orbit free", "site": "orbit.app" }),
    },
    VideoFormat {
        name: "feature-announcement",
        title: "Feature announcement",
        aspects: &["16:9", "9:16", "1:1"],
        length: "15 s (20 s with benefits)",
        look: "editorial",
        feel: "smooth",
        video_type: "promo",
        about: "logo, the feature as a headline, the feature on screen (5 s hero), up to 3 benefits, end card",
        own: &[
            slot("feature", Text(70)).must(),
            slot("detail", Text(110)),
            Slot {
                retired: true,
                ..slot("kicker", Text(24))
            },
            slot("shot", Media).must().hint("screenshot of the feature"),
            slot("benefits", List(0, 3, 48)),
            CTA,
            SITE,
        ],
        plan: feature_announcement,
        example: || json!({ "name": "Orbit", "feature": "Focus hours are here", "detail": "Orbit guards your deep work from meetings", "shot": "product.png", "benefits": ["Blocks meetings for you", "Syncs with your team", "One click to set"], "cta": "Update Orbit", "site": "orbit.app" }),
    },
    VideoFormat {
        name: "testimonial",
        title: "Testimonial or quote",
        aspects: &["1:1", "16:9", "9:16", "4:5"],
        length: "11 s (15 s with a number)",
        look: "editorial",
        feel: "calm",
        video_type: "other",
        about: "logo, the quote held 5.5 s with who said it, an optional number, the call to action over the picture",
        own: &[
            slot("quote", Text(66))
                .must()
                .hint("the words, without quote marks"),
            slot("person", Text(48))
                .must()
                .hint("name, and role or company"),
            slot("number", Number).hint("a result, such as 40"),
            slot("number_label", Text(48)),
            slot("number_suffix", Text(6)),
            CTA,
            SITE,
            slot("picture", Media)
                .hint("the person or the product, ended on (else the end is a card)"),
        ],
        plan: testimonial,
        example: || json!({ "name": "Orbit", "quote": "We stopped double-booking in the first week", "person": "Maya Lin, Head of Ops at Fieldwork", "number": 40, "number_label": "fewer meetings a month", "number_suffix": "%", "cta": "Try Orbit free", "site": "orbit.app", "picture": "team.jpg" }),
    },
];

pub fn video_format_names() -> Vec<&'static str> {
    VIDEO_FORMATS.iter().map(|format| format.name).collect()
}

pub fn video_format(name: &str) -> Result<&'static VideoFormat, String> {
    VIDEO_FORMATS
        .iter()
        .find(|format| format.name == name)
        .ok_or_else(|| {
            format!(
                "Unknown format \"{name}\". Formats: {}.",
                video_format_names().join(", ")
            )
        })
}

fn describe_slot(slot: &Slot) -> String {
    let span = |low: usize, high: usize| {
        if low == high {
            low.to_string()
        } else {
            format!("{low}-{high}")
        }
    };
    let kind = match slot.kind {
        Text(most) => format!("text \u{2264}{most}"),
        List(low, high, each) => format!("{} texts \u{2264}{each}", span(low, high)),
        MediaList(low, high) => format!("{low}-{high} media"),
        Media => "media".into(),
        Number => "number".into(),
        Music => "music".into(),
        Brand => "brand".into(),
    };
    let optional = if slot.required { "" } else { "?" };
    let hint = if slot.hint.is_empty() {
        String::new()
    } else {
        format!(": {}", slot.hint)
    };
    format!("{}{optional} ({kind}{hint})", slot.key)
}

fn filled(value: &Value) -> bool {
    value.as_str().is_some_and(|text| !text.trim().is_empty())
}

fn check_slot(name: &str, slot: &Slot, value: &Value) -> Result<(), String> {
    let place = format!("{name} slot {}", slot.key);
    let text_length = |value: &Value| length_of(value.as_str().unwrap_or(""));
    match slot.kind {
        Text(most) => {
            if !filled(value) {
                return Err(format!("{place} is text."));
            }
            let long = text_length(value);
            if long > most {
                return Err(format!("{place} is {long} characters, at most {most}."));
            }
        }
        List(low, high, each) => {
            let list = value
                .as_array()
                .filter(|list| (low..=high).contains(&list.len()));
            let Some(list) = list else {
                let count = if low == high {
                    low.to_string()
                } else {
                    format!("{low} to {high}")
                };
                return Err(format!("{place} is a list of {count} texts."));
            };
            for (index, entry) in list.iter().enumerate() {
                if !filled(entry) || text_length(entry) > each {
                    return Err(format!(
                        "{place}[{index}] is text of 1 to {each} characters."
                    ));
                }
            }
        }
        MediaList(low, high) => {
            let fits = value
                .as_array()
                .is_some_and(|list| (low..=high).contains(&list.len()) && list.iter().all(filled));
            if !fits {
                return Err(format!(
                    "{place} is a list of {low} to {high} imported media names."
                ));
            }
        }
        Number if !value.is_number() => return Err(format!("{place} is a number.")),
        Number => {}
        Brand if !filled(value) => return Err(format!("{place} is the name of a brand kit.")),
        _ if !filled(value) => return Err(format!("{place} is the name of an imported file.")),
        _ => {}
    }
    Ok(())
}

/// A format with its slots filled: what `compose` takes, the song, and the beat each cue marks.
#[derive(Debug, Clone, PartialEq)]
pub struct Expanded {
    pub compose: Object,
    pub music: Option<String>,
    pub cues: Vec<(String, usize)>,
}

/// Checks a format's slots and plans its beats. A problem names the slot.
pub fn expand_video_format(
    name: &str,
    slots: &Object,
    aspect: Option<&str>,
) -> Result<Expanded, String> {
    expand_video_format_with_options(name, slots, aspect, None, None, None, None, &[])
}

/// Checks a format's slots and plans its beats with optional seeded `look`/`feel` variation
/// and optional musical `rhythm`/`cues` snapping.
#[allow(clippy::too_many_arguments)]
pub fn expand_video_format_with_options(
    name: &str,
    slots: &Object,
    aspect: Option<&str>,
    look: Option<&str>,
    feel: Option<&str>,
    seed: Option<u32>,
    rhythm: Option<&Rhythm>,
    cues_in: &[Cue],
) -> Result<Expanded, String> {
    let format = video_format(name)?;
    for key in slots.keys() {
        if !format.slots().any(|slot| slot.key == key) {
            return Err(format!(
                "{name} has no slot \"{key}\". Slots: {}.",
                format.slot_names()
            ));
        }
    }
    for slot in format.slots() {
        match slots.get(slot.key).filter(|value| !value.is_null()) {
            None if slot.required => {
                return Err(format!(
                    "{name} needs slot {}: {}.",
                    slot.key,
                    describe_slot(slot)
                ));
            }
            Some(value) if !slot.retired => check_slot(name, slot, value)?,
            _ => {}
        }
    }
    if given(slots, "logo").is_none() && given(slots, "name").is_none() {
        return Err(format!(
            "{name} needs logo (a picture) or name (the wordmark)."
        ));
    }
    let chosen = aspect.unwrap_or(format.aspects[0]);
    if !format.aspects.contains(&chosen) {
        return Err(format!(
            "{name} comes in {}, not {chosen}.",
            format.aspects.join(", ")
        ));
    }
    let mut cues = Vec::new();
    let mut duration = 0.0;
    let mut beats: Vec<Value> = Vec::new();
    for (index, beat) in (format.plan)(slots)?.into_iter().enumerate() {
        let mut beat = object(beat);
        if let Some(Value::String(cue)) = beat.remove("cue") {
            cues.push((cue, index));
        }
        duration += beat.get("dur").and_then(Value::as_f64).unwrap_or(0.0);
        beats.push(Value::Object(beat));
    }
    // Snap intermediate beat durations to musical cues/beats when timing is provided.
    if (rhythm.is_some() || !cues_in.is_empty()) && beats.len() > 1 {
        let mut bounds = Vec::with_capacity(beats.len() + 1);
        bounds.push(0.0);
        for beat in &beats {
            let d = beat.get("dur").and_then(Value::as_f64).unwrap_or(0.0);
            bounds.push(bounds.last().copied().unwrap_or(0.0) + d);
        }
        let leasts: Vec<f64> = beats
            .iter()
            .map(|b| (b.get("dur").and_then(Value::as_f64).unwrap_or(1.0) * 0.75).max(0.8))
            .collect();
        super::compose::snap_bounds_to_hits(&mut bounds, duration, rhythm, cues_in, 30.0, &leasts);
        let beat_count = beats.len();
        for (i, beat) in beats.iter_mut().enumerate() {
            if i + 1 < beat_count
                && let Some(obj) = beat.as_object_mut()
            {
                obj.insert("dur".into(), json!(round_to(bounds[i + 1] - bounds[i], 2)));
            }
        }
    }
    // The last beat holds to the end, so the total sets its length.
    if let Some(Value::Object(last)) = beats.last_mut() {
        last.remove("dur");
    }
    let resolved_look = look
        .filter(|s| !s.trim().is_empty())
        .or_else(|| seed.map(|s| look_for_seed(f64::from(s))))
        .unwrap_or(format.look);
    let resolved_feel = feel
        .filter(|s| !s.trim().is_empty())
        .or_else(|| seed.map(|s| feel_for_seed(f64::from(s))))
        .unwrap_or(format.feel);
    let mut compose = object(json!({
        "format": chosen, "duration": round_to(duration, 2), "look": resolved_look,
        "feel": resolved_feel, "type": format.video_type, "beats": beats,
    }));
    if let Some(s) = seed {
        compose.insert("seed".into(), json!(s.clamp(1, 1_000_000)));
    }
    if let Some(r) = rhythm
        && let Ok(val) = serde_json::to_value(r)
    {
        compose.insert("rhythm".into(), val);
    }
    if !cues_in.is_empty()
        && let Ok(val) = serde_json::to_value(cues_in)
    {
        compose.insert("cues".into(), val);
    }
    if let Some(brand) = given(slots, "brand") {
        compose.insert("brand".into(), brand.clone());
    }
    let music = given(slots, "music")
        .and_then(Value::as_str)
        .map(str::to_string);
    Ok(Expanded {
        compose,
        music,
        cues,
    })
}

/// Builds an expanded format with `build`. Copy longer than a beat's planned length makes that
/// beat (and the video) longer instead of failing. Returns what was made and what made it.
pub fn build_video_format(
    plan: &Object,
    mut build: impl FnMut(&Object) -> Result<Composed, BlocksError>,
) -> Result<(Composed, Object), BlocksError> {
    let mut plan = plan.clone();
    let count = plan
        .get("beats")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    for tries in 0.. {
        let error = match build(&plan) {
            Ok(made) => return Ok((made, plan)),
            Err(error) => error,
        };
        let BlocksError::Compose {
            beat,
            least,
            needed,
            ..
        } = &error
        else {
            return Err(error);
        };
        if tries > count + 1 {
            return Err(error);
        }
        let total = plan.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
        let slow = beat.and_then(|index| plan.get_mut("beats")?.get_mut(index)?.get_mut("dur"));
        if let (Some(least), Some(dur)) = (*least, slow) {
            let was = dur.as_f64().unwrap_or(0.0);
            *dur = json!(least);
            plan.insert("duration".into(), json!(round(total + least - was)));
        } else if let Some(needed) = *needed {
            let longer = (needed * 100.0).ceil() / 100.0;
            plan.insert("duration".into(), json!(longer));
        } else {
            return Err(error);
        }
    }
    unreachable!("every try returns or goes on")
}

/// Every format in one line, or one format's slots and an example op.
pub fn video_formats_text(name: Option<&str>) -> Result<String, String> {
    let Some(name) = name else {
        let mut lines = vec![
            "formats: whole videos with a fixed shape, length, structure, pacing and type. format {name, slots:{\u{2026}}, aspect?, scene?, id?, seed?} builds one; library {topic:\"formats\", name} gives its slots and an example.".to_string(),
        ];
        lines.extend(VIDEO_FORMATS.iter().map(|format| {
            format!(
                "{}: {}, {}, {}: {}.",
                format.name,
                format.title,
                format.aspects.join(" or "),
                format.length,
                format.about
            )
        }));
        return Ok(lines.join("\n"));
    };
    let format = video_format(name)?;
    let kind = if format.video_type == "other" {
        String::new()
    } else {
        format!(", a {}", format.video_type)
    };
    let slots: Vec<String> = format
        .slots()
        .filter(|slot| !slot.retired)
        .map(describe_slot)
        .collect();
    Ok([
        format!(
            "{name}: {}. {} (aspect picks; the first is the default), {}, look {}, feel {}{kind}. {}.",
            format.title,
            format.aspects.join(" or "),
            format.length,
            format.look,
            format.feel,
            format.about
        ),
        format!(
            "slots: {}. Media slots take imported pictures or videos by name; logo or name is needed.",
            slots.join(", ")
        ),
        "cues: music and sound cues at each section (at:\"cue:hero\"), for SFX on what moves."
            .to_string(),
        format!(
            "example: {}",
            json!({ "op": "format", "name": name, "slots": (format.example)() })
        ),
    ]
    .join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_example_fills_its_format_and_a_wrong_slot_is_named() {
        for format in &VIDEO_FORMATS {
            let made = expand_video_format(format.name, &object((format.example)()), None)
                .unwrap_or_else(|error| panic!("{error}"));
            assert_eq!(
                made.cues.len(),
                made.compose["beats"].as_array().unwrap().len()
            );
            assert!(
                video_formats_text(Some(format.name))
                    .unwrap()
                    .contains("cta")
            );
        }
        let wrong = object(json!({ "name": "Orbit", "hok": "Hi" }));
        let error = expand_video_format("social-promo", &wrong, None).unwrap_err();
        assert!(error.contains("no slot \"hok\""), "{error}");
        let short = object(json!({ "name": "Orbit" }));
        let error = expand_video_format("social-promo", &short, None).unwrap_err();
        assert!(error.contains("needs slot hook"), "{error}");
    }
}
