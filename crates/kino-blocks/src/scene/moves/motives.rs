//! Why a moment may take an accent: what was measured at a cue, or near a time.
//!
//! An accent (a flash, a shake, a strobe) needs a reason: light or an impact in the footage, a seam
//! or a rest in the song, a top accent, a drum fill. `reason_for` finds it for one kind of accent and
//! otherwise refuses with the nearest cue that would do. `reason_for_hit` takes any moment, and a
//! moment with nothing measured at it is a small hit.
use super::backdrop::FRAME;
use super::runner::refuse;
use crate::BlocksError;
use crate::scene::values::{round, round_to};
use kino_schema::{Cue, CueKind};
use serde::Deserialize;
use serde_json::Value;

/// An event this close to the cue is at the cue.
const NEAR: f64 = 2.5 * FRAME;
/// The picture may come up to 2 frames before its cue, never after it.
const EARLY: f64 = 2.0 * FRAME + 1e-6;
/// A time given in seconds takes the reason measured within this many frames of it.
const SNAP_FRAMES: f64 = 3.0;
const SNAP: f64 = SNAP_FRAMES * FRAME + 1e-6;
/// How strong a moment is when nothing was measured at it.
const WEAK: f64 = 0.3;
/// The weight of a clip's moment that someone marked.
const MARKED: f64 = 0.6;

/// What a moment is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motive {
    Light,
    Seam,
    Accent,
    Impact,
    /// A rest in the song.
    Dropout,
    Fill,
    Beat,
    /// A moment of a clip that someone marked.
    Footage,
    /// A cue with nothing measured at it.
    Cue,
    /// A time without a cue.
    Time,
}

impl Motive {
    pub fn word(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Seam => "seam",
            Self::Accent => "accent",
            Self::Impact => "impact",
            Self::Dropout => "dropout",
            Self::Fill => "fill",
            Self::Beat => "beat",
            Self::Footage => "footage",
            Self::Cue => "cue",
            Self::Time => "time",
        }
    }

    pub fn phrase(self) -> &'static str {
        match self {
            Self::Light => "light in the shot",
            Self::Seam => "a song seam",
            Self::Accent => "a top accent",
            Self::Impact => "an impact in the footage",
            Self::Dropout => "a rest in the song",
            Self::Fill => "a drum fill before it",
            Self::Beat => "a weak accent or beat",
            Self::Footage => "a marked moment in a clip",
            Self::Cue => "a cue with nothing measured",
            Self::Time => "a time with no cue",
        }
    }
}

/// The accents that need a reason of their own. (A hit takes any.)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accent {
    Flash,
    Shake,
    ImpactFrame,
    Dip,
    Strobe,
}

impl Accent {
    pub fn named(name: &str) -> Option<Self> {
        Some(match name {
            "flash" => Self::Flash,
            "shake" => Self::Shake,
            "impact-frame" => Self::ImpactFrame,
            "dip" => Self::Dip,
            "strobe" => Self::Strobe,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::Flash => "flash",
            Self::Shake => "shake",
            Self::ImpactFrame => "impact-frame",
            Self::Dip => "dip",
            Self::Strobe => "strobe",
        }
    }

    fn needs(self) -> &'static [Motive] {
        match self {
            Self::Flash => &[Motive::Light, Motive::Seam, Motive::Accent],
            Self::Shake => &[Motive::Impact, Motive::Seam, Motive::Accent],
            Self::ImpactFrame => &[Motive::Impact],
            Self::Dip => &[Motive::Dropout],
            Self::Strobe => &[Motive::Fill],
        }
    }

    fn takes(self, reason: &Reason) -> bool {
        self.needs().contains(&reason.motive)
    }

    fn needs_phrase(self) -> String {
        let phrases: Vec<&str> = self.needs().iter().map(|motive| motive.phrase()).collect();
        phrases.join(" or ")
    }
}

/// Light or an impact measured in a clip, in scene seconds.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Event {
    pub kind: String,
    pub at: f64,
    pub confidence: Option<f64>,
    /// "contact" (something hits) or "frame" (the clip cuts to an impact frame of its own).
    pub how: Option<String>,
    /// Which way the hit goes: "left", "up", "down-right", ...
    pub dir: Option<String>,
    pub frames: Option<u32>,
    /// When the light starts to rise.
    pub from: Option<f64>,
    pub layer: Option<String>,
    /// The second of the clip's file.
    pub media: Option<f64>,
}

/// One reason for an accent.
#[derive(Debug, Clone, PartialEq)]
pub struct Reason {
    pub motive: Motive,
    /// 0 to 1: how hard the picture may answer.
    pub weight: f64,
    /// The footage event behind it.
    pub event: Option<Event>,
    /// The drum hits of a fill.
    pub onsets: Vec<f64>,
}

impl Reason {
    fn new(motive: Motive, weight: f64) -> Self {
        Self {
            motive,
            weight,
            event: None,
            onsets: Vec::new(),
        }
    }

    fn weighing(self, weight: f64) -> Self {
        Self { weight, ..self }
    }

    /// The way its hit goes, when the footage has one.
    pub fn dir(&self) -> Option<&str> {
        self.event.as_ref()?.dir.as_deref()
    }

    /// The clip it was measured in.
    pub fn layer(&self) -> Option<&str> {
        self.event.as_ref()?.layer.as_deref()
    }
}

impl Event {
    fn reason(&self) -> Option<Reason> {
        let motive = match self.kind.as_str() {
            "impact" => Motive::Impact,
            "light" => Motive::Light,
            _ => return None,
        };
        let mut reason = Reason::new(motive, self.confidence.unwrap_or(0.5));
        reason.event = Some(self.clone());
        Some(reason)
    }

    /// The call that pins a cue to this moment of its clip, when the clip's own time is known.
    fn pin(&self) -> Option<String> {
        let (layer, media) = (self.layer.as_deref().unwrap_or_default(), self.media?);
        Some(format!(
            "set_cues {{cues:[{{name:\"hit-1\", layer:\"{layer}\", media:{media}}}]}}, then at \"cue:hit-1\""
        ))
    }
}

/// What was measured around the move: the `at` it was given, the document's cues and the footage
/// events.
#[derive(Debug, Clone, Default)]
pub struct Measured {
    at: Option<Value>,
    pub cues: Vec<Cue>,
    events: Vec<Event>,
}

/// The reason under an accent.
#[derive(Debug, Clone)]
pub struct Found {
    pub cue: Option<Cue>,
    pub at: f64,
    pub reason: Reason,
    /// The weight that was measured; `reason.weight` is the one to use.
    pub measured: f64,
    /// The reason sits at its own time, not at the time that was sent.
    pub snapped: bool,
    pub note: Option<String>,
    /// For a hit: the drum fill before it.
    pub fill: Option<Reason>,
    /// For a hit: the moment is a rest in the song.
    pub rest: bool,
}

impl Found {
    fn new(cue: Option<Cue>, at: f64, reason: Reason) -> Self {
        Self {
            cue,
            at,
            measured: reason.weight,
            reason,
            snapped: false,
            note: None,
            fill: None,
            rest: false,
        }
    }

    /// Where the reason is, for a message.
    pub fn place(&self) -> String {
        match &self.cue {
            Some(cue) => format!("cue:{}", cue.name),
            None => format!("{} s", round(self.at)),
        }
    }
}

/// How the move's `at` was written.
enum Asked<'a> {
    Cue(&'a str),
    Time,
    /// Beside a layer or an animation, or "auto".
    Other,
}

fn asked(at: Option<&Value>) -> Option<Asked<'_>> {
    let text = match at? {
        Value::Number(_) => return Some(Asked::Time),
        Value::String(text) => text.trim(),
        _ => return None,
    };
    let is_number = |text: &str| text.parse::<f64>().is_ok();
    if is_number(text) || text.strip_prefix(['f', 'F']).is_some_and(is_number) {
        return Some(Asked::Time);
    }
    if text.starts_with("auto") {
        return Some(Asked::Other);
    }
    let (how, name) = text.split_once(':')?;
    match how {
        "cue" => Some(Asked::Cue(name.trim())),
        "after" | "with" => Some(Asked::Other),
        _ => None,
    }
}

/// `words` split at its last + or - when a number follows: "drop-0.03" is (drop, -0.03).
fn with_offset(words: &str) -> Option<(&str, f64)> {
    let at = words.rfind(['+', '-']).filter(|at| *at > 0)?;
    let size: f64 = words[at + 1..].trim().parse().ok()?;
    let sign = if words[at..].starts_with('-') {
        -1.0
    } else {
        1.0
    };
    Some((words[..at].trim(), sign * size))
}

/// How hard the picture may answer a song seam.
fn seam_weight(kind: &str) -> Option<f64> {
    Some(match kind {
        "drop" => 1.0,
        "return" => 0.9,
        "switch" => 0.8,
        "vocal-in" | "build" => 0.6,
        "intro" | "outro" => 0.5,
        _ => return None,
    })
}

fn rest_weight(kind: &str) -> Option<f64> {
    Some(match kind {
        "break" => 0.7,
        "dropout" => 0.9,
        _ => return None,
    })
}

/// The kind of a cue that `fit_music` names song-<kind>-<n>.
fn song_kind(name: &str) -> Option<&str> {
    let (kind, number) = name.strip_prefix("song-")?.rsplit_once('-')?;
    let digits = !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit());
    digits.then_some(kind)
}

/// A drum fill before `time`: the last run of 4 or more onsets, evenly spaced at most 0.22 s apart,
/// that ends just before it.
fn fill_before(time: f64, cues: &[Cue]) -> Option<Vec<f64>> {
    let mut onsets: Vec<f64> = cues
        .iter()
        .filter(|cue| cue.kind == CueKind::Onset)
        .map(|cue| cue.time)
        .filter(|at| *at < time - 0.02 && *at > time - 1.5)
        .collect();
    onsets.sort_by(f64::total_cmp);
    let last = *onsets.last()?;
    if time - last > 0.25 {
        return None;
    }
    let unbroken = onsets
        .windows(2)
        .rev()
        .take_while(|two| two[1] - two[0] <= 0.22)
        .count();
    let run = onsets.split_off(onsets.len() - 1 - unbroken);
    if run.len() < 4 {
        return None;
    }
    let gaps = run.windows(2).map(|two| two[1] - two[0]);
    let widest = gaps.clone().fold(f64::NEG_INFINITY, f64::max);
    let closest = gaps.fold(f64::INFINITY, f64::min);
    (widest <= 1.6 * closest).then_some(run)
}

fn nearest_first<T>(list: &mut [T], time: f64, time_of: impl Fn(&T) -> f64) {
    let away = |entry: &T| (time_of(entry) - time).abs();
    list.sort_by(|a, b| away(a).total_cmp(&away(b)));
}

fn is_numbered(cue: &Cue) -> bool {
    matches!(cue.kind, CueKind::Beat | CueKind::Onset)
}

/// "0.05 s earlier", or "the same frame".
fn distance(from: f64, to: f64) -> String {
    let gap = round((to - from).abs());
    if gap == 0.0 {
        return "the same frame".into();
    }
    format!("{gap} s {}", if to < from { "earlier" } else { "later" })
}

fn measured_weight(weight: f64) -> f64 {
    weight.clamp(0.2, 1.0)
}

/// A reason near a time: at a cue, or a footage event with no cue.
struct Near<'a> {
    cue: Option<&'a Cue>,
    time: f64,
    reason: Reason,
}

impl Near<'_> {
    fn name(&self) -> String {
        if let Some(cue) = self.cue {
            return format!("cue:{}", cue.name);
        }
        let what = match self.reason.motive {
            Motive::Light => "light",
            _ => "an impact",
        };
        format!("{what} in {}", self.reason.layer().unwrap_or("the footage"))
    }
}

impl Measured {
    /// The facts of a move at `start`; without any, it is at that time and nothing is measured.
    pub fn read(facts: Option<&Value>, start: f64) -> Self {
        let Some(facts) = facts else {
            return Self {
                at: Some(start.into()),
                ..Self::default()
            };
        };
        let list = |key: &str| facts[key].as_array().into_iter().flatten().cloned();
        Self {
            at: facts.get("at").filter(|at| !at.is_null()).cloned(),
            cues: list("cues")
                .filter_map(|cue| serde_json::from_value(cue).ok())
                .collect(),
            events: list("events")
                .filter_map(|event| serde_json::from_value(event).ok())
                .collect(),
        }
    }

    /// The move's `at` as it was written, for a message.
    fn written(&self, time: f64) -> String {
        match &self.at {
            Some(Value::String(text)) => Value::from(text.as_str()).to_string(),
            Some(at) => at.as_f64().unwrap_or(time).to_string(),
            None => time.to_string(),
        }
    }

    /// Everything a cue is: a song seam or rest that fit_music measured, a top accent, a footage
    /// event, a drum fill before it.
    fn reasons_at(&self, cue: &Cue) -> Vec<Reason> {
        let mut found = Vec::new();
        let measured_song = cue.kind == CueKind::Marker && cue.fitted == Some(true);
        if let Some(kind) = song_kind(&cue.name).filter(|_| measured_song) {
            found.extend(seam_weight(kind).map(|weight| Reason::new(Motive::Seam, weight)));
            found.extend(rest_weight(kind).map(|weight| Reason::new(Motive::Dropout, weight)));
        }
        let top = cue.rank == Some(1) || cue.weight.is_some_and(|weight| weight >= 0.6);
        if cue.kind == CueKind::Accent && top {
            found.push(Reason::new(Motive::Accent, cue.weight.unwrap_or(0.6)));
        }
        let here = |event: &&Event| (event.at - cue.time).abs() <= NEAR;
        found.extend(self.events.iter().filter(here).filter_map(Event::reason));
        if let Some(onsets) = fill_before(cue.time, &self.cues) {
            let mut fill = Reason::new(Motive::Fill, 0.7);
            fill.onsets = onsets;
            found.push(fill);
        }
        found
    }

    /// The strongest reason a cue gives for `accent`; the first of equals.
    fn best_at(&self, cue: &Cue, accent: Accent) -> Option<Reason> {
        let fitting = self.reasons_at(cue).into_iter().rev();
        fitting
            .filter(|reason| accent.takes(reason))
            .max_by(|a, b| a.weight.total_cmp(&b.weight))
    }

    /// The hit in the footage under a shake: its direction wins over whatever a seam weighs.
    fn hit_under(&self, cue: &Cue, accent: Accent) -> Option<Reason> {
        let reasons = self.reasons_at(cue).into_iter().rev();
        reasons
            .filter(|reason| accent == Accent::Shake && reason.motive == Motive::Impact)
            .max_by(|a, b| a.weight.total_cmp(&b.weight))
    }

    /// The cue the move names, with the offset after its name.
    fn cue_named(&self, name: &str) -> Option<(&Cue, f64)> {
        let find = |name: &str| self.cues.iter().find(|cue| cue.name == name);
        if let Some(cue) = find(name) {
            return Some((cue, 0.0));
        }
        let (name, offset) = with_offset(name)?;
        Some((find(name)?, offset))
    }

    /// A refusal that says why, and the nearest cue that would motivate this accent or how to pin
    /// one.
    fn refuse<T>(&self, accent: Accent, why: &str, time: f64) -> Result<T, BlocksError> {
        let (name, needs) = (accent.name(), accent.needs_phrase());
        let fits = |cue: &&Cue| self.reasons_at(cue).iter().any(|entry| accent.takes(entry));
        let mut fitting: Vec<&Cue> = self.cues.iter().filter(fits).collect();
        nearest_first(&mut fitting, time, |cue| cue.time);
        if let Some(cue) = fitting.first() {
            return refuse(format!(
                "impact-accent {name}: {why}. An accent needs a cue that motivates it ({needs}): try at \"cue:{}\".",
                cue.name
            ));
        }
        let pinned = |event: &&Event| {
            let takes = event.reason().is_some_and(|reason| accent.takes(&reason));
            takes && event.media.is_some()
        };
        let mut events: Vec<&Event> = self.events.iter().filter(pinned).collect();
        nearest_first(&mut events, time, |event| event.at);
        let hint = events.first().and_then(|event| {
            let what = if event.kind == "light" {
                "light"
            } else {
                "an impact"
            };
            let layer = event.layer.as_deref().unwrap_or_default();
            let (at, pin) = (round(event.at), event.pin()?);
            Some(format!("The clip {layer} has {what} at {at} s: {pin}."))
        });
        let hint = hint.unwrap_or_else(|| "None in this edit: leave this moment plain.".into());
        refuse(format!(
            "impact-accent {name}: {why}. An accent needs a cue that motivates it ({needs}). {hint}"
        ))
    }

    /// The reasons for `accent` near `time`, nearest first.
    fn reasons_near(&self, accent: Accent, time: f64) -> Vec<Near<'_>> {
        let at_cues = self.cues.iter().filter(|cue| !is_numbered(cue));
        let mut found: Vec<Near> = at_cues
            .filter_map(|cue| {
                Some(Near {
                    cue: Some(cue),
                    time: cue.time,
                    reason: self.best_at(cue, accent)?,
                })
            })
            .collect();
        let at_events = self.events.iter().filter_map(|event| {
            let reason = event.reason().filter(|reason| accent.takes(reason))?;
            Some(Near {
                cue: None,
                time: event.at,
                reason,
            })
        });
        found.extend(at_events);
        nearest_first(&mut found, time, |near| near.time);
        found
    }

    /// An accent at a plain time: on the reason measured within `SNAP_FRAMES` of it, else a small
    /// one at the time itself. A dip and a strobe need their rest or fill.
    fn reason_at_time(&self, accent: Accent, time: f64) -> Result<Found, BlocksError> {
        let said = format!("at {} s", round(time));
        let mut reasons = self.reasons_near(accent, time);
        let close = |near: &Near| (near.time - time).abs() <= SNAP;
        // A cue within reach wins over a footage event: the effect check reads the cue.
        let near = reasons
            .iter()
            .position(|near| close(near) && near.cue.is_some())
            .or((!reasons.is_empty()).then_some(0))
            .map(|index| reasons.swap_remove(index));
        if let Some(near) = near.as_ref().filter(|near| close(near)) {
            return Ok(snapped_to(near, &said, time));
        }
        if matches!(accent, Accent::Dip | Accent::Strobe) {
            let why = format!("at {} is a time, not a reason", self.written(time));
            return self.refuse(accent, &why, time);
        }
        let name = accent.name();
        let far = match &near {
            Some(near) => format!(
                "the nearest {name} reason, {} ({}), is {} s {}",
                near.name(),
                near.reason.motive.phrase(),
                round((near.time - time).abs()),
                if near.time < time { "earlier" } else { "later" }
            ),
            None => format!("nothing in this edit measures {}", accent.needs_phrase()),
        };
        let mut found = Found::new(None, time, Reason::new(Motive::Time, WEAK));
        found.snapped = true;
        found.note = Some(format!(
            "{said}: no measured reason within {SNAP_FRAMES} frames, a small {name} (weight {WEAK}); {far}; a cut within {SNAP_FRAMES} frames is its reason for effect_fit"
        ));
        Ok(found)
    }

    /// The reason for `accent` at the move's `at`, or a refusal that names a better cue.
    pub fn reason_for(&self, accent: Accent, time: f64) -> Result<Found, BlocksError> {
        let name = match asked(self.at.as_ref()) {
            Some(Asked::Time) => return self.reason_at_time(accent, time),
            Some(Asked::Cue(name)) => name,
            _ => {
                let why = format!("at {} is a time, not a reason", self.written(time));
                return self.refuse(accent, &why, time);
            }
        };
        let Some((cue, offset)) = self.cue_named(name) else {
            return self.refuse(accent, &format!("there is no cue \"{name}\""), time);
        };
        if !(-EARLY..=1e-6).contains(&offset) {
            return self.refuse(accent, &off_its_cue(name, offset), time);
        }
        let best = self
            .hit_under(cue, accent)
            .or_else(|| self.best_at(cue, accent));
        if is_numbered(cue) && !(accent == Accent::Strobe && best.is_some()) {
            let why = format!("cue:{} is a beat number, not a reason", cue.name);
            return self.refuse(accent, &why, time);
        }
        let Some(reason) = best else {
            return self.refuse(accent, &self.why_unfit(cue, accent), time);
        };
        let weight = measured_weight(reason.weight);
        let at = cue.time + offset;
        Ok(Found::new(Some(cue.clone()), at, reason.weighing(weight)))
    }

    /// Why a cue does not motivate `accent`.
    fn why_unfit(&self, cue: &Cue, accent: Accent) -> String {
        let name = &cue.name;
        let mut phrases: Vec<&str> = Vec::new();
        for reason in self.reasons_at(cue) {
            if !phrases.contains(&reason.motive.phrase()) {
                phrases.push(reason.motive.phrase());
            }
        }
        if phrases.is_empty() && name.starts_with("song-") && cue.fitted != Some(true) {
            return format!(
                "cue:{name} was set by hand, not measured: song seams and rests come from fit_music"
            );
        }
        let has = if phrases.is_empty() {
            format!("cue:{name} has nothing measured at it")
        } else {
            format!("cue:{name} is {}", phrases.join(" and "))
        };
        format!("{has}; {} needs {}", accent.name(), accent.needs_phrase())
    }

    /// The reason under a hit, which takes any cue or time. Besides the measured reasons it reads a
    /// weak accent and a marked moment of a clip; a moment with nothing measured weighs `WEAK`.
    /// `weight` replaces the measured weight.
    pub fn reason_for_hit(&self, time: f64, weight: Option<f64>) -> Result<Found, BlocksError> {
        let given = weight.map(|weight| weight.clamp(0.1, 1.0));
        let weighed = |measured: f64| measured_weight(given.unwrap_or(measured));
        let ask = asked(self.at.as_ref());
        let (cue, offset, moved) = if let Some(Asked::Cue(name)) = ask {
            let (cue, offset) = self.hit_cue(name)?;
            (cue, offset, None)
        } else if let Some(cue) = ask.and_then(|_| self.cue_near(time)) {
            let (written, at) = (self.written(time), round(cue.time));
            let gap = distance(time, cue.time);
            let note = format!("at {written} → cue:{} at {at} s ({gap})", cue.name);
            (cue, 0.0, Some(note))
        } else {
            let mut found = Found::new(None, time, Reason::new(Motive::Time, weighed(WEAK)));
            found.measured = WEAK;
            found.note = Some(format!(
                "at {} is a time with no cue: in a music edit effect_fit reads a cut within {SNAP_FRAMES} frames of it as its reason, else asks for one: pin it with set_cues {{cues:[{{name:\"hit-1\", time:{}}}]}} (or layer + media for a clip's moment), then at \"cue:hit-1\"",
                self.written(time),
                round(time)
            ));
            return Ok(found);
        };

        let reasons = self.hit_reasons(cue);
        let of = |motive: Motive| reasons.iter().find(|reason| reason.motive == motive);
        let (rest, fill) = (of(Motive::Dropout), of(Motive::Fill));
        // The strongest reason; the first of equals.
        let best = reasons
            .iter()
            .filter(|reason| !matches!(reason.motive, Motive::Dropout | Motive::Fill))
            .rev()
            .max_by(|a, b| a.weight.total_cmp(&b.weight));
        let chosen = best.or(rest).or(fill);
        let unmeasured = chosen.is_none().then(|| {
            format!(
                "cue:{} has nothing measured at it: a small hit (weight {WEAK}); weight:<0.1 to 1> sizes a moment kino did not measure",
                cue.name
            )
        });
        let chosen = chosen.cloned().unwrap_or_else(|| {
            let motive = if is_numbered(cue) {
                Motive::Beat
            } else {
                Motive::Cue
            };
            Reason::new(motive, WEAK)
        });
        let measured = measured_weight(chosen.weight);
        let notes: Vec<String> = moved.iter().cloned().chain(unmeasured).collect();
        Ok(Found {
            cue: Some(cue.clone()),
            at: cue.time + offset,
            rest: chosen.motive == Motive::Dropout,
            reason: chosen.weighing(weighed(measured)),
            measured,
            snapped: moved.is_some(),
            note: (!notes.is_empty()).then(|| notes.join("; ")),
            fill: fill.cloned(),
        })
    }

    fn hit_cue(&self, name: &str) -> Result<(&Cue, f64), BlocksError> {
        let Some((cue, offset)) = self.cue_named(name) else {
            return refuse(format!(
                "impact-accent hit: there is no cue \"{name}\"; give one of the document's cues, or a time."
            ));
        };
        if !(-EARLY..=1e-6).contains(&offset) {
            return refuse(format!("impact-accent hit: {}.", off_its_cue(name, offset)));
        }
        Ok((cue, offset))
    }

    /// The cue within `SNAP_FRAMES` of a plain time; a beat or onset number is no cue.
    fn cue_near(&self, time: f64) -> Option<&Cue> {
        let near = |cue: &&Cue| !is_numbered(cue) && (cue.time - time).abs() <= SNAP;
        let mut cues: Vec<&Cue> = self.cues.iter().filter(near).collect();
        nearest_first(&mut cues, time, |cue| cue.time);
        cues.first().copied()
    }

    fn hit_reasons(&self, cue: &Cue) -> Vec<Reason> {
        let mut reasons = self.reasons_at(cue);
        let top = reasons.iter().any(|reason| reason.motive == Motive::Accent);
        if cue.kind == CueKind::Accent && !top {
            reasons.push(Reason::new(Motive::Beat, cue.weight.unwrap_or(WEAK)));
        }
        let pinned = cue.kind == CueKind::Marker && cue.layer.is_some() && cue.media.is_some();
        if pinned && !cue.name.starts_with("song-") {
            reasons.push(Reason::new(Motive::Footage, cue.weight.unwrap_or(MARKED)));
        }
        reasons
    }
}

fn off_its_cue(name: &str, offset: f64) -> String {
    format!(
        "the picture may come up to 2 frames ({} s) early, never late; {name} is off by {} s",
        round_to(EARLY, 3),
        round(offset)
    )
}

/// An accent moved from a plain time onto the reason measured beside it.
fn snapped_to(near: &Near, said: &str, time: f64) -> Found {
    // The effect check reads a footage moment only as a cue pinned to its clip.
    let pin = match near.cue {
        Some(_) => None,
        None => near.reason.event.as_ref().and_then(Event::pin),
    };
    let pin = pin.map(|call| format!("; effect_fit reads it as a cue: {call}"));
    let note = format!(
        "{said} → {} at {} s ({}, {}){}",
        near.name(),
        round(near.time),
        distance(time, near.time),
        near.reason.motive.phrase(),
        pin.unwrap_or_default()
    );
    let weight = measured_weight(near.reason.weight);
    let reason = near.reason.clone().weighing(weight);
    let mut found = Found::new(near.cue.cloned(), near.time, reason);
    found.snapped = true;
    found.note = Some(note);
    found
}
