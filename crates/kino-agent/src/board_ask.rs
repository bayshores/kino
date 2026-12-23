//! The storyboard checkpoint ask and shot-diff formatter: `notes`
//! {action:"checkpoint", id:"board"} refuses a missing board, a gap and open items, says when an
//! approval still stands, passes by the person's settings, or asks the person with the board's
//! shots: one sentence a shot with kino's measured numbers, flagged and plain shots first, at
//! most 8 unless they say "all shots". After a redo or an approve with notes, the next ask says
//! which shots changed as asked, which changed without being asked and which were named but not
//! changed; after a lapse, only the changed shots are listed.
//!
//! The shape, waived and unheard-lines lines follow the headline (the shape line and the round's
//! shape facts from the footage files' majority shape, as shapeAsk), the treatment pick lines
//! follow the idea, and the guessed bans line follows the calls. A board whose hook, reveal and
//! payoff all lack a designed move is refused with move_needed (move_picks.rs).
//!
//! The crop and ask lines the full check kept for the round's revision (stop_lines.rs) follow
//! the shape line.

use std::collections::HashSet;

use chrono::{SecondsFormat, Utc};
use kino_schema::{
    Board, BoardCrop, BoardInPoint, BoardMove, BoardShot, BoardSound, BoardSoundKeep, BoardSubject,
    BoardText, DashboardSettings, Document, LayerType,
};
use kino_store::AgentState;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::AgentService;
use crate::board_look::{Measures, clip, is_unplanned_shot, num, plural, sec};
use crate::brief_save::Refusal;
use crate::drawn_film::{DrawnFilm, Program};
use crate::types::{AgentError, CallerContext, ToolResponse};

// Shots in one ask, unless the person asks for all of them.
const ASK_SHOTS: usize = 8;
// Plain shots named on the "Plain" line before the rest are counted.
const PLAIN_NAMED: usize = 6;
// Flags named on the "Look at" line, and lapse reasons on the first line.
const LOOK_AT: usize = 3;
const REASONS: usize = 3;
// A quoted text is cut to this many characters.
const QUOTE: usize = 32;
// The shot sentences share 35 tokens a shot at 2.5 characters a token; the lines after a redo
// fit in 105 tokens.
const SHOT_TOKENS: f64 = 35.0;
const CHARS_PER_TOKEN: f64 = 2.5;
const CHANGED_TOKENS: f64 = 105.0;
const SENTENCE_MAX: usize = 150;
const SENTENCE_MIN: usize = 60;
// The board's words for a shot kino draws are cut to this many characters.
const OWN_WORDS: usize = 100;
// Shots named in one change line, and what-words for one shot, before the rest are counted.
const CHANGE_SHOTS: usize = 3;
const CHANGE_WORDS: usize = 2;
const REDONE_READS: [&str; 2] = ["redo", "approve with notes"];
const HELD_LINE: &str = "Your settings pass this stop: it waits only for the question above.";

// ---- what changed between two boards --------------------------------

/// One shot changed past kino's tolerances: its id, its place in the board now and what changed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct ShotChange {
    pub id: String,
    pub what: Vec<String>,
}

/// A shot the board no longer has, by its times on the board it was on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct RemovedShot {
    pub id: String,
    pub start: f64,
    pub end: f64,
}

/// What changed between two boards: the shots kept or added (in the new board's order), the
/// shots removed, a new order (not counting the named shots moving), and another music layer.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Changes {
    pub shots: Vec<ShotChange>,
    pub removed: Vec<RemovedShot>,
    pub order: bool,
    pub music: bool,
}

fn sec_value(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

// What changed in one shot kept from `was`, in the order they are named. The cue is not counted:
// it moves when a shot before it changes.
fn shot_what(was: &BoardShot, shot: &BoardShot, frame: (f64, f64)) -> Vec<String> {
    let mut what = Vec::new();
    if was.media != shot.media {
        what.push("footage");
    }
    let in_point = match (&was.in_point, &shot.in_point) {
        (BoardInPoint::Seconds(a), BoardInPoint::Seconds(b)) => {
            crate::board::frames_diff(*a, *b) > crate::board::CUT_FRAMES
        }
        (a, b) => a != b,
    };
    if in_point {
        what.push("in-point");
    }
    if crate::board::frames_diff(was.dur, shot.dur) > crate::board::CUT_FRAMES {
        what.push("length");
    }
    let crop = match (&was.crop, &shot.crop) {
        (BoardCrop::Box(a), BoardCrop::Box(b)) => {
            let (moved, resized) = crate::board::crop_change(*a, *b, frame.0, frame.1);
            moved > crate::board::CROP_SHARE || resized > crate::board::CROP_SHARE
        }
        (a, b) => a != b,
    };
    if crop {
        what.push("crop");
    }
    if was.follow != shot.follow {
        what.push("follow");
    }
    if was.pacing != shot.pacing {
        what.push("pacing");
    }
    if was.text != shot.text {
        what.push("text");
    }
    if was.sound != shot.sound {
        what.push("sound");
    }
    if was.move_spec != shot.move_spec {
        what.push("move");
    }
    what.into_iter().map(String::from).collect()
}

/// The shots that changed between two boards past kino's tolerances:
/// what-words in this order: added, moved, footage, in-point, length, crop, follow, pacing, text,
/// sound, move. When only the named shots moved, each says "moved" and the order is not new.
pub(crate) fn shot_changes(
    before: &Board,
    after: &Board,
    frame: (f64, f64),
    named: &[String],
) -> Changes {
    let old: Vec<&str> = before.shots.iter().map(|shot| shot.id.as_str()).collect();
    let kept: HashSet<&str> = after.shots.iter().map(|shot| shot.id.as_str()).collect();
    let was: Vec<&str> = old.iter().copied().filter(|id| kept.contains(id)).collect();
    let now: Vec<&str> = after
        .shots
        .iter()
        .map(|shot| shot.id.as_str())
        .filter(|id| old.contains(id))
        .collect();
    let others = |ids: &[&str]| -> Vec<String> {
        ids.iter()
            .filter(|id| !named.iter().any(|n| n == *id))
            .map(|id| id.to_string())
            .collect()
    };
    let reordered = was != now;
    let by_named = reordered && !named.is_empty() && others(&was) == others(&now);
    let moved: HashSet<&str> = if by_named {
        named
            .iter()
            .map(String::as_str)
            .filter(|id| {
                was.iter().position(|w| w == id) != now.iter().position(|n| n == id)
                    && was.contains(id)
            })
            .collect()
    } else {
        HashSet::new()
    };
    let mut shots = Vec::new();
    for shot in &after.shots {
        let what = match before.shots.iter().find(|prior| prior.id == shot.id) {
            Some(prior) => {
                let mut what = Vec::new();
                if moved.contains(shot.id.as_str()) {
                    what.push("moved".to_string());
                }
                what.extend(shot_what(prior, shot, frame));
                what
            }
            None => vec!["added".to_string()],
        };
        if !what.is_empty() {
            shots.push(ShotChange {
                id: shot.id.clone(),
                what,
            });
        }
    }
    let removed = before
        .shots
        .iter()
        .filter(|shot| !kept.contains(shot.id.as_str()))
        .map(|shot| RemovedShot {
            id: shot.id.clone(),
            start: sec_value(shot.cue),
            end: sec_value(shot.cue + shot.dur),
        })
        .collect();
    Changes {
        shots,
        removed,
        order: reordered && !by_named,
        music: before.music != after.music,
    }
}

// ---- since the board the person answered -----------------------

/// What changed since the board the person answered with a redo or an approve with notes
/// (round.redone): the shots they named, those changed as asked, those changed without being
/// asked, those named but not changed, the removed shots and every changed shot.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Redone {
    pub stop: String,
    #[serde(default)]
    pub named: Vec<String>,
    #[serde(default)]
    pub asked: Vec<String>,
    #[serde(default)]
    pub unasked: Vec<ShotChange>,
    #[serde(default)]
    pub missed: Vec<String>,
    #[serde(default)]
    pub removed: Vec<RemovedShot>,
    #[serde(default)]
    pub changed: Vec<ShotChange>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub order: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub music: bool,
}

fn read_of(round: &Value) -> Option<&str> {
    round["answer"]["read_as"]
        .as_str()
        .or_else(|| round["readAs"].as_str())
}

/// The video's frame: the main scene's size.
fn frame_of(doc: &Document) -> (f64, f64) {
    doc.scenes
        .iter()
        .find(|scene| !scene.is_component)
        .map_or((0.0, 0.0), |scene| (scene.width, scene.height))
}

/// After a redo or an approve with notes of the latest board round (either shape: this app's
/// rejected or approved_with_notes with readAs and named, or the original's answered with
/// answer.read_as and answer.named), what changed since the board it showed; else None.
pub(crate) fn redone_since(state: &AgentState, doc: &Document) -> Option<Redone> {
    let board = doc.board.as_ref()?;
    let previous = state
        .stops
        .iter()
        .rev()
        .find(|round| round["kind"] == "board" && round["status"] != "lapsed")?;
    let answered_status = matches!(
        previous["status"].as_str(),
        Some("answered" | "rejected" | "approved_with_notes")
    );
    let id = previous["id"].as_str()?;
    let answered = state.extra.get("boardAnswered")?;
    if !answered_status
        || !read_of(previous).is_some_and(|read| REDONE_READS.contains(&read))
        || answered["stop"] != id
    {
        return None;
    }
    let copy: Board = serde_json::from_value(answered["copy"].clone()).ok()?;
    let named: Vec<String> = previous["answer"]["named"]
        .as_array()
        .or_else(|| previous["named"].as_array())
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let changes = shot_changes(&copy, board, frame_of(doc), &named);
    let song = changes.music
        || answered.get("musicFile").is_some_and(|file| {
            *file != crate::board::music_file_of(doc, board).map_or(Value::Null, Value::from)
        });
    let changed_ids: HashSet<&str> = changes
        .shots
        .iter()
        .map(|entry| entry.id.as_str())
        .chain(changes.removed.iter().map(|entry| entry.id.as_str()))
        .collect();
    let unasked = if named.is_empty() {
        Vec::new()
    } else {
        changes
            .shots
            .iter()
            .filter(|entry| !named.contains(&entry.id))
            .cloned()
            .collect()
    };
    Some(Redone {
        stop: id.to_string(),
        asked: named
            .iter()
            .filter(|id| changed_ids.contains(id.as_str()))
            .cloned()
            .collect(),
        missed: named
            .iter()
            .filter(|id| !changed_ids.contains(id.as_str()))
            .cloned()
            .collect(),
        named,
        unasked,
        removed: changes.removed,
        changed: changes.shots,
        order: changes.order,
        music: song,
    })
}

/// After an approval lapsed: why, the changed shots and the stop that approved the board; else
/// None. Also None when Auto mode let that board go on: the person never saw it, so the ask shows
/// them every shot.
pub(crate) fn lapsed_changes(state: &AgentState, doc: &Document) -> Option<Value> {
    let index = crate::board::active_approval(state)?;
    let frozen: crate::board::FrozenBoard =
        serde_json::from_value(state.boards[index].clone()).ok()?;
    if frozen.lapsed.is_none() || frozen.by == crate::stops::BY_AUTO {
        return None;
    }
    let changes = crate::board::lapse_now(&frozen, doc);
    let why = if changes.lapse.is_empty() {
        vec![crate::board::BACK.to_string()]
    } else {
        changes.lapse
    };
    Some(json!({ "why": why, "ids": changes.changed_shots, "approved": frozen.stop }))
}

// ---- the ask's text --------------------------------------------------------

struct Entry<'a> {
    shot: &'a BoardShot,
    n: usize,
    measures: Measures,
    /// The programs that draw it, once they are built.
    drawn: Vec<&'a Program>,
}

impl Entry<'_> {
    /// The board's own words for a shot kino draws.
    fn own(&self) -> Option<&str> {
        match &self.shot.move_spec {
            Some(BoardMove::Own { own, .. }) if self.shot.media == "none" => Some(own),
            _ => None,
        }
    }

    /// Whether the shot shows words: the board's, or those its program prints.
    fn titled(&self) -> bool {
        matches!(self.shot.text, BoardText::Spec(_))
            || self.drawn.iter().any(|program| !program.words.is_empty())
    }
}

// "drawn by mosaic from title letters", or "" before a program is built.
fn drawn_by(drawn: &[&Program]) -> String {
    let list: Vec<String> = drawn
        .iter()
        .take(2)
        .map(|program| match program.reads.as_slice() {
            [] => program.name.clone(),
            [one] => format!("{} from {one}", program.name),
            [first, rest @ ..] => {
                format!("{} from {first} and {} more", program.name, rest.len())
            }
        })
        .collect();
    match (list.is_empty(), drawn.len() - list.len()) {
        (true, _) => String::new(),
        (_, 0) => format!("drawn by {}", list.join(" and ")),
        (_, more) => format!("drawn by {} and {more} more", list.join(", ")),
    }
}

#[derive(Clone, Copy)]
struct Most {
    what: usize,
    quote: usize,
    sound: usize,
}

// The fields in the order they are tried, with the shortest each is cut to.
const FIELDS: [(&str, usize); 3] = [("what", 12), ("quote", 16), ("sound", 12)];

impl Most {
    fn get(&self, field: &str) -> usize {
        match field {
            "what" => self.what,
            "quote" => self.quote,
            _ => self.sound,
        }
    }

    fn set(&mut self, field: &str, value: usize) {
        match field {
            "what" => self.what = value,
            "quote" => self.quote = value,
            _ => self.sound = value,
        }
    }
}

fn numbers(list: &[usize]) -> String {
    match list {
        [] => String::new(),
        [one] => one.to_string(),
        [rest @ .., last] => format!(
            "{} and {last}",
            rest.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn joined(list: &[usize]) -> String {
    list.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

fn span_of(shot: &BoardShot) -> String {
    format!("{}\u{2013}{} s", sec(shot.cue), sec(shot.cue + shot.dur))
}

// "Shot 2, 1.25-3.33 s: the red dragon, 100% in crop, 4% from edge; no text." Every flag of the
// shot is said here. The person's ask names no move (fitSentences never shows one).
fn write_sentence(entry: &Entry, most: Most) -> String {
    let flags = &entry.measures.flags;
    let under = |flag: &str| {
        if flags.iter().any(|f| f == flag) {
            ", under the app's captions"
        } else {
            ""
        }
    };
    let shot = entry.shot;
    let by = drawn_by(&entry.drawn);
    let picture = if shot.media == "none" {
        let own = entry.own().map(|own| clip(own, most.what));
        match (own, by.is_empty()) {
            (Some(own), true) => own,
            (Some(own), false) => format!("{own}, {by}"),
            (None, false) => by,
            (None, true) => "no footage".to_string(),
        }
    } else if entry.measures.inside.is_empty() {
        "no subject marked".to_string()
    } else {
        let what = match &shot.subject {
            BoardSubject::Detail(subject) => subject.what.as_str(),
            BoardSubject::None(_) => "the subject",
        };
        let least = entry.measures.inside.iter().min().copied().unwrap_or(0);
        let mut picture = format!("{}, {least}% in crop", clip(what, most.what));
        if let Some(edge) = entry.measures.edge.filter(|edge| *edge < 5) {
            picture.push_str(&if edge == 0 {
                ", touching its edge".to_string()
            } else {
                format!(", {edge}% from edge")
            });
        }
        if let Some(eyes) = entry.measures.eyes {
            picture.push_str(&if !(0..=100).contains(&eyes) {
                ", eyes outside it".to_string()
            } else {
                format!(
                    ", eyes {eyes}% from top{}",
                    under(crate::board_look::EYES_UNDER_CAPTIONS)
                )
            });
        }
        picture
    };
    let text = match &shot.text {
        BoardText::None(_) => {
            let words: Vec<&str> = (entry.drawn.iter())
                .map(|program| program.words.as_str())
                .filter(|words| !words.is_empty())
                .collect();
            if !words.is_empty() {
                format!("; \"{}\" drawn", clip(&words.join(" "), most.quote))
            } else if entry.own().is_some() {
                String::new()
            } else {
                "; no text".to_string()
            }
        }
        BoardText::Spec(spec) => {
            let more: String = spec
                .more
                .iter()
                .flatten()
                .map(|line| format!(" + \"{}\"", clip(&line.text, most.quote)))
                .collect();
            format!(
                "; \"{}\"{more} in {} {}{}",
                clip(&spec.text, most.quote),
                spec.family,
                spec.weight,
                under(crate::board_look::TEXT_UNDER_CAPTIONS)
            )
        }
    };
    let heard = match &shot.sound {
        BoardSound::None(_) => String::new(),
        BoardSound::Spec(sound) => {
            let own = match &sound.keep {
                Some(BoardSoundKeep::Label(label)) if label == "all" => {
                    "the clip's own sound".to_string()
                }
                Some(BoardSoundKeep::Range([a, b])) => {
                    format!("the clip's own sound {}-{} s", num(*a), num(*b))
                }
                _ => String::new(),
            };
            let what = sound
                .what
                .as_deref()
                .filter(|what| !what.is_empty())
                .map(|what| clip(what, most.sound))
                .unwrap_or_default();
            let parts: Vec<String> = [what, own].into_iter().filter(|s| !s.is_empty()).collect();
            let words = if parts.is_empty() {
                "a sound".to_string()
            } else {
                parts.join(" + ")
            };
            format!("; sound: {words}")
        }
    };
    format!(
        "Shot {}, {}: {picture}{text}{heard}.",
        entry.n,
        span_of(shot)
    )
}

// The listed shots' sentences within `room` characters in all: the longest sentence gives up 4
// characters of its longest free word at a time, each kept between SENTENCE_MIN and SENTENCE_MAX.
fn fit_sentences(entries: &[&Entry], room: f64) -> Vec<String> {
    let mut most: Vec<Most> = entries
        .iter()
        .map(|entry| Most {
            what: if entry.own().is_some() { OWN_WORDS } else { 40 },
            quote: QUOTE,
            sound: 40,
        })
        .collect();
    let mut texts: Vec<String> = entries
        .iter()
        .zip(&most)
        .map(|(entry, most)| write_sentence(entry, *most))
        .collect();
    let length = |text: &String| text.chars().count();
    loop {
        let total: usize = texts.iter().map(|text| length(text) + 1).sum();
        let shrinkable = |index: usize, floor: usize| {
            length(&texts[index]) > floor
                && FIELDS
                    .iter()
                    .any(|(field, least)| most[index].get(field) > *least)
        };
        let over: Vec<usize> = (0..texts.len())
            .filter(|&index| shrinkable(index, SENTENCE_MAX))
            .collect();
        let pool = if !over.is_empty() {
            over
        } else if total as f64 > room {
            (0..texts.len())
                .filter(|&index| shrinkable(index, SENTENCE_MIN))
                .collect()
        } else {
            Vec::new()
        };
        let Some(&first) = pool.first() else {
            break;
        };
        let longest = pool.iter().copied().fold(first, |a, b| {
            if length(&texts[b]) > length(&texts[a]) {
                b
            } else {
                a
            }
        });
        let open: Vec<&str> = FIELDS
            .iter()
            .filter(|(field, least)| most[longest].get(field) > *least)
            .map(|(field, _)| *field)
            .collect();
        let field = open.iter().copied().fold(open[0], |a, b| {
            if most[longest].get(a) >= most[longest].get(b) {
                a
            } else {
                b
            }
        });
        let least = FIELDS
            .iter()
            .find(|(name, _)| *name == field)
            .map_or(0, |(_, least)| *least);
        let value = most[longest].get(field).saturating_sub(4).max(least);
        most[longest].set(field, value);
        texts[longest] = write_sentence(entries[longest], most[longest]);
    }
    texts
}

// "shot 2 (subject 4% from the crop edge), shots 3 and 7 (no subject marked)".
fn look_at(entries: &[&Entry]) -> String {
    let mut by_flag: Vec<(String, Vec<usize>)> = Vec::new();
    for entry in entries {
        for flag in &entry.measures.flags {
            match by_flag.iter_mut().find(|(name, _)| name == flag) {
                Some((_, list)) => list.push(entry.n),
                None => by_flag.push((flag.clone(), vec![entry.n])),
            }
        }
    }
    let named: Vec<String> = by_flag
        .iter()
        .take(LOOK_AT)
        .map(|(flag, list)| match list.as_slice() {
            [one] => format!("shot {one} ({flag})"),
            list if list.len() > LOOK_AT => format!("{} shots ({flag})", list.len()),
            [rest @ .., last] => format!("shots {} and {last} ({flag})", joined(rest)),
            [] => String::new(),
        })
        .collect();
    let more = by_flag.len() - named.len();
    let tail = if more > 0 {
        format!(", and {}", plural(more, "more flag"))
    } else {
        String::new()
    };
    format!("{}{tail}", named.join(", "))
}

// "Plain, footage plus words: shots 3, 4 and 7." The shots that name no move; None when none,
// or when no shot names a move.
fn plain_line(shots: &[Entry]) -> Option<String> {
    if !shots.iter().any(|entry| entry.shot.move_spec.is_some()) {
        return None;
    }
    let plain: Vec<usize> = shots
        .iter()
        .filter(|entry| is_unplanned_shot(entry.shot))
        .map(|entry| entry.n)
        .collect();
    if plain.is_empty() {
        return None;
    }
    if plain.len() == shots.len() && shots.len() > 1 {
        return Some(format!(
            "Plain, footage plus words: all {} shots (no designed move).",
            shots.len()
        ));
    }
    let named = &plain[..plain.len().min(PLAIN_NAMED)];
    let more = plain.len() - named.len();
    let list = if more > 0 {
        format!("{} and {more} more", joined(named))
    } else {
        numbers(named)
    };
    let word = if plain.len() == 1 { "shot" } else { "shots" };
    Some(format!("Plain, footage plus words: {word} {list}."))
}

// The sound effects in one line; on the video's first ask, where to get some.
fn sound_line(shots: &[Entry], made: &str, sound_files: bool, offer: bool) -> Option<String> {
    if !made.is_empty() {
        return Some(made.to_string());
    }
    let heard: Vec<usize> = shots
        .iter()
        .filter(|entry| matches!(entry.shot.sound, BoardSound::Spec(_)))
        .map(|entry| entry.n)
        .collect();
    if !heard.is_empty() {
        if heard.len() == shots.len() {
            return None;
        }
        let word = if heard.len() == 1 { "shot" } else { "shots" };
        return Some(format!("Sound effects only on {word} {}.", numbers(&heard)));
    }
    let offered = if offer && !sound_files {
        " Send me sound files, or say so and I add a few from kino's library."
    } else {
        ""
    };
    Some(format!("No sound effects.{offered}"))
}

fn fresh_line(fresh: &str) -> Option<&'static str> {
    match fresh {
        "ran" => Some("Fresh-eyes check: ran."),
        "skipped" => Some("Fresh-eyes check: skipped (no second agent in this app)."),
        "not reported" => Some("Fresh-eyes check: not reported."),
        _ => None,
    }
}

// "crop", "crop and text", "crop, text and 2 more".
fn what_words(what: &[String], most: usize) -> String {
    if what.len() <= most {
        return what.join(" and ");
    }
    format!("{} and {} more", what[..most].join(", "), what.len() - most)
}

/// One entry of a change line: a shot on the board now (its place and what changed), or a removed
/// shot by its times.
#[derive(Clone)]
enum Changed {
    Present {
        id: String,
        n: usize,
        what: Vec<String>,
    },
    Removed {
        id: String,
        start: f64,
        end: f64,
    },
}

impl Changed {
    fn id(&self) -> &str {
        match self {
            Self::Present { id, .. } | Self::Removed { id, .. } => id,
        }
    }
}

#[derive(Clone, Copy)]
struct Limits {
    most: usize,
    shots: usize,
}

// "shots 3 and 5", "shot 7 (crop), the shot at 8-9 s (removed)", then ", and N more".
fn change_list(entries: &[Changed], with_what: bool, limits: Limits) -> String {
    let named = &entries[..entries.len().min(limits.shots)];
    let more = entries.len() - named.len();
    let tail = if more > 0 {
        format!(", and {more} more")
    } else {
        String::new()
    };
    let places: Option<Vec<usize>> = named
        .iter()
        .map(|entry| match entry {
            Changed::Present { n, .. } => Some(*n),
            Changed::Removed { .. } => None,
        })
        .collect();
    if !with_what && let Some(places) = places {
        if more > 0 {
            return if places.len() == 1 {
                format!("shot {} and {more} more", places[0])
            } else {
                format!("shots {}{tail}", joined(&places))
            };
        }
        return if places.len() == 1 {
            format!("shot {}", places[0])
        } else {
            format!("shots {}", numbers(&places))
        };
    }
    let names: Vec<String> = named
        .iter()
        .map(|entry| match entry {
            Changed::Present { n, what, .. } => {
                if with_what {
                    format!("shot {n} ({})", what_words(what, limits.most))
                } else {
                    format!("shot {n}")
                }
            }
            Changed::Removed { start, end, .. } => {
                format!(
                    "the shot at {}\u{2013}{} s (removed)",
                    num(*start),
                    num(*end)
                )
            }
        })
        .collect();
    format!("{}{tail}", names.join(", "))
}

fn board_wide(redone: &Redone) -> String {
    let wide: Vec<&str> = [
        redone.order.then_some("the shot order"),
        redone.music.then_some("the music"),
    ]
    .into_iter()
    .flatten()
    .collect();
    match wide.as_slice() {
        [] => String::new(),
        [one] => (*one).to_string(),
        [a, b] => format!("{a} and {b}"),
        _ => wide.join(", "),
    }
}

/// The lines after a redo, and the shots to list first in groups (asked, unasked, missed; or
/// every changed shot when they named none), or None when no shot changed.
fn redone_lines(
    redone: &Redone,
    places: &[(String, usize)],
) -> (Vec<String>, Option<Vec<Vec<String>>>) {
    let stop = &redone.stop;
    let wide = board_wide(redone);
    let mut what: Vec<(&str, &Vec<String>)> = Vec::new();
    for entry in redone.changed.iter().chain(&redone.unasked) {
        match what.iter_mut().find(|(id, _)| *id == entry.id) {
            Some(slot) => slot.1 = &entry.what,
            None => what.push((&entry.id, &entry.what)),
        }
    }
    let place = |id: &str| places.iter().find(|(shot, _)| shot == id).map(|(_, n)| *n);
    let present = |ids: Vec<&str>| -> Vec<Changed> {
        let mut found: Vec<(usize, &str)> = ids
            .into_iter()
            .filter_map(|id| place(id).map(|n| (n, id)))
            .collect();
        found.sort_by_key(|(n, _)| *n);
        found
            .into_iter()
            .map(|(n, id)| Changed::Present {
                id: id.to_string(),
                n,
                what: what
                    .iter()
                    .find(|(shot, _)| *shot == id)
                    .map(|(_, list)| (*list).clone())
                    .unwrap_or_default(),
            })
            .collect()
    };
    let removed: Vec<Changed> = redone
        .removed
        .iter()
        .map(|entry| Changed::Removed {
            id: entry.id.clone(),
            start: entry.start,
            end: entry.end,
        })
        .collect();
    let ids = |list: &[Changed]| -> Vec<String> {
        list.iter()
            .filter(|entry| matches!(entry, Changed::Present { .. }))
            .map(|entry| entry.id().to_string())
            .collect()
    };
    let full = Limits {
        most: CHANGE_WORDS,
        shots: CHANGE_SHOTS,
    };
    if redone.named.is_empty() {
        let mut changed = present(what.iter().map(|(id, _)| *id).collect());
        changed.extend(removed);
        if changed.is_empty() {
            let line = if wide.is_empty() {
                format!("Nothing changed since {stop}.")
            } else {
                format!("Changed since {stop}: {wide}.")
            };
            return (vec![line], None);
        }
        let also = if wide.is_empty() {
            String::new()
        } else {
            format!("; also {wide}")
        };
        let line = format!(
            "Changed since {stop}: {}{also}.",
            change_list(&changed, true, full)
        );
        return (vec![line], Some(vec![ids(&changed)]));
    }
    let is_named = |id: &str| redone.named.iter().any(|named| named == id);
    let mut asked = present(redone.asked.iter().map(String::as_str).collect());
    asked.extend(removed.iter().filter(|e| is_named(e.id())).cloned());
    let mut unasked = present(redone.unasked.iter().map(|e| e.id.as_str()).collect());
    unasked.extend(removed.iter().filter(|e| !is_named(e.id())).cloned());
    let missed = present(redone.missed.iter().map(String::as_str).collect());
    let write = |limits: Limits| -> Vec<String> {
        let mut lines = Vec::new();
        if !asked.is_empty() {
            lines.push(format!(
                "Changed as you asked in {stop}: {}.",
                change_list(&asked, false, limits)
            ));
        }
        if !unasked.is_empty() {
            lines.push(format!(
                "Changed without being asked: {}.",
                change_list(&unasked, true, limits)
            ));
        }
        if !missed.is_empty() {
            lines.push(format!(
                "Named but not changed: {}.",
                change_list(&missed, false, limits)
            ));
        }
        if !wide.is_empty() {
            lines.push(format!("Also changed: {wide}."));
        }
        lines
    };
    let fits = |lines: &[String]| {
        (lines.join("\n").chars().count() as f64 / CHARS_PER_TOKEN).ceil() <= CHANGED_TOKENS
    };
    let tries = [
        full,
        Limits {
            most: 1,
            shots: CHANGE_SHOTS,
        },
        Limits { most: 1, shots: 2 },
        Limits { most: 1, shots: 1 },
    ];
    let mut lines = Vec::new();
    for limits in tries {
        lines = write(limits);
        if fits(&lines) {
            break;
        }
    }
    let groups = (!asked.is_empty() || !unasked.is_empty())
        .then(|| vec![ids(&asked), ids(&unasked), ids(&missed)]);
    (lines, groups)
}

// What is heard besides the shots' sound effects: the music layer, else the other audio layers.
fn audio_words(music: Option<&str>, audio: &[String]) -> String {
    if let Some(music) = music {
        return format!("music: {music}");
    }
    if audio.is_empty() {
        return "no music".to_string();
    }
    let list = if audio.len() > 2 {
        format!("{} and {} more", audio[..2].join(", "), audio.len() - 2)
    } else {
        audio.join(", ")
    };
    format!("no music, audio: {list}")
}

/// What the ask reads from the video: its frame, length, music layer's
/// name and the other audio layers' names.
pub(crate) struct Facts {
    frame: (f64, f64),
    seconds: f64,
    music: Option<String>,
    audio: Vec<String>,
    film: DrawnFilm,
}

impl Facts {
    pub(crate) fn of(doc: &Document) -> Self {
        let scene = doc.scenes.iter().find(|scene| !scene.is_component);
        let music = doc
            .board
            .as_ref()
            .map_or("none", |board| board.music.as_str());
        let name = |layer: &kino_schema::Layer| {
            if layer.name.is_empty() {
                layer.id.clone()
            } else {
                layer.name.clone()
            }
        };
        Self {
            frame: frame_of(doc),
            seconds: scene.map_or(0.0, |scene| scene.duration),
            film: scene.map(DrawnFilm::of).unwrap_or_default(),
            music: crate::board_op::board_span(doc, music).music,
            audio: scene
                .map(|scene| {
                    scene
                        .layers
                        .iter()
                        .filter(|layer| layer.layer_type == LayerType::Audio && layer.id != music)
                        .map(name)
                        .collect()
                })
                .unwrap_or_default(),
        }
    }
}

/// What one ask is built from beside the board.
struct AskInput<'a> {
    id: &'a str,
    facts: &'a Facts,
    message: Option<&'a str>,
    idea: Option<&'a str>,
    sound_files: bool,
    offer_sound: bool,
    all: bool,
    changed: Option<&'a Value>,
    fresh: Option<&'a str>,
    redone: Option<&'a Redone>,
    bans: &'a [String],
    /// The shape the video guessed against its footage's (shape_ask), or "".
    shape: &'a str,
    /// The check's crop line and ask line for this revision (stop_lines.rs), or "".
    crops: &'a str,
    ask: &'a str,
    waived: &'a str,
    /// The clips' spoken lines when none is heard (unheard_lines_line), or "".
    heard: &'a str,
    /// The treatments to pick from (treatments.rs pick_lines), until the person picked one.
    pick: &'a [String],
}

/// "Lines: your clips say N lines; none is heard (L3.2 "...", ...)." when the video's clips have
/// spoken lines and every one is muted, else "".
pub(crate) fn unheard_lines_line(lines: &[(String, String, f64, bool)]) -> String {
    if lines.is_empty() || lines.iter().any(|(_, _, _, heard)| *heard) {
        return String::new();
    }
    let named: Vec<String> = lines
        .iter()
        .take(2)
        .map(|(layer, text, from, _)| {
            // Math.round: halves round up.
            let at = (from + 0.5).floor() as i64;
            format!("{layer}.{at} \"{}\"", text.replace('"', "'"))
        })
        .collect();
    let more = if lines.len() > 2 { ", ..." } else { "" };
    format!(
        "Lines: your clips say {}; none is heard ({}{more}).",
        plural(lines.len(), "line"),
        named.join(", ")
    )
}

/// The ask's text and its counts of shots.
struct Asked {
    text: String,
    listed: usize,
    flagged: usize,
    total: usize,
}

// Plain shots first (flagged ones first among them), then flagged shots, then the rest.
fn flagged_first(shots: &[Entry], list: &[usize]) -> Vec<usize> {
    let rank = |index: usize| {
        let entry = &shots[index];
        (if is_unplanned_shot(entry.shot) { 0 } else { 2 })
            + usize::from(entry.measures.flags.is_empty())
    };
    (0..4)
        .flat_map(|place| list.iter().copied().filter(move |i| rank(*i) == place))
        .collect()
}

/// The ask for the board stop.
fn board_ask(board: &Board, input: &AskInput) -> Asked {
    let facts = input.facts;
    let shots: Vec<Entry> = board
        .shots
        .iter()
        .enumerate()
        .map(|(index, shot)| Entry {
            shot,
            n: index + 1,
            measures: crate::board_look::shot_measures(shot, facts.frame.0, facts.frame.1),
            drawn: facts.film.in_shot(shot),
        })
        .collect();
    let mut lines = Vec::new();
    if let Some(changed) = input.changed {
        let why: Vec<&str> = changed["why"]
            .as_array()
            .map(|list| list.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let more = if why.len() > REASONS {
            format!("; and {} more", why.len() - REASONS)
        } else {
            String::new()
        };
        let approved = changed["approved"]
            .as_str()
            .map(|stop| format!(" ({stop})"))
            .unwrap_or_default();
        lines.push(format!(
            "The storyboard changed since you approved it{approved}; asking again ({}): {}{more}.",
            input.id,
            why[..why.len().min(REASONS)].join("; ")
        ));
    } else {
        lines.push(format!(
            "The storyboard is ready ({}): {}, {} s, {}\u{d7}{}, {}.",
            input.id,
            plural(shots.len(), "shot"),
            sec(facts.seconds),
            num(facts.frame.0),
            num(facts.frame.1),
            audio_words(facts.music.as_deref(), &facts.audio)
        ));
    }
    // Right after the headline: the shape kino guessed against the footage's, the crops and what
    // the ask points to (the check's lines for this revision), the findings called fine, then
    // the clips' lines none hears.
    for line in [
        input.shape,
        input.crops,
        input.ask,
        input.waived,
        input.heard,
    ] {
        if !line.is_empty() {
            lines.push(line.to_string());
        }
    }
    if input.changed.is_none()
        && let Some(message) = input.message
    {
        lines.push(format!("Brief: {message}"));
    }
    if let Some(idea) = input.idea {
        lines.push(format!("Idea: {idea}"));
    }
    // The treatments to pick from, until the person picked one.
    lines.extend(input.pick.iter().cloned());
    let places: Vec<(String, usize)> = shots
        .iter()
        .map(|entry| (entry.shot.id.clone(), entry.n))
        .collect();
    let since = input.redone.map(|redone| redone_lines(redone, &places));
    if let Some((since_lines, _)) = &since {
        lines.extend(since_lines.iter().cloned());
    }
    if !board.calls.is_empty() {
        lines.push(format!(
            "My calls (say no to any): {}",
            board.calls.join(" \u{b7} ")
        ));
    }
    // A ban is the person's words: the ones the agent guessed are asked, never applied as gates.
    if !input.bans.is_empty() {
        lines.push(format!(
            "Bans I guessed (which are yours?): {}",
            input.bans.join(" \u{b7} ")
        ));
    }
    if let Some(line) = input.fresh.and_then(fresh_line) {
        lines.push(line.to_string());
    }

    let index_of = |id: &str| shots.iter().position(|entry| entry.shot.id == id);
    let since_groups = since.as_ref().and_then(|(_, groups)| groups.clone());
    let mut groups: Option<Vec<Vec<usize>>> = since_groups.as_ref().map(|groups| {
        groups
            .iter()
            .map(|group| group.iter().filter_map(|id| index_of(id)).collect())
            .collect()
    });
    let changed_ids: Option<Vec<String>> = input.changed.map(|changed| {
        changed["ids"]
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default()
    });
    let is_changed = |index: usize| {
        changed_ids
            .as_ref()
            .is_some_and(|ids| ids.contains(&shots[index].shot.id))
    };
    if let (Some(groups), Some(_)) = (groups.as_mut(), &changed_ids) {
        // A shot the lapse names that no group has comes last.
        let grouped: HashSet<usize> = groups.iter().flatten().copied().collect();
        let last: Vec<usize> = (0..shots.len())
            .filter(|i| is_changed(*i) && !grouped.contains(i))
            .collect();
        groups.push(last);
    }
    let every: Vec<usize> = (0..shots.len()).collect();
    let (candidates, ordered): (Vec<usize>, Vec<usize>) = match &groups {
        Some(groups) => {
            let first: Vec<usize> = groups
                .iter()
                .flat_map(|group| flagged_first(&shots, group))
                .collect();
            if input.all {
                let rest: Vec<usize> = every
                    .iter()
                    .copied()
                    .filter(|i| !first.contains(i))
                    .collect();
                let mut ordered = first.clone();
                ordered.extend(flagged_first(&shots, &rest));
                (every.clone(), ordered)
            } else {
                (first.clone(), first)
            }
        }
        None => {
            let candidates: Vec<usize> = if changed_ids.is_some() && !input.all {
                every.iter().copied().filter(|i| is_changed(*i)).collect()
            } else {
                every.clone()
            };
            let ordered = flagged_first(&shots, &candidates);
            (candidates, ordered)
        }
    };
    let mut flagged: Vec<usize> = candidates
        .iter()
        .copied()
        .filter(|i| !shots[*i].measures.flags.is_empty())
        .collect();
    flagged.sort_unstable();
    if let Some(plain) = plain_line(&shots) {
        lines.push(plain);
    }
    if !flagged.is_empty() {
        let entries: Vec<&Entry> = flagged.iter().map(|i| &shots[*i]).collect();
        lines.push(format!("Look at: {}.", look_at(&entries)));
    }
    let listed: Vec<usize> = if input.all {
        ordered.clone()
    } else {
        // A shot with a title takes a place before one without.
        let (titled, rest): (Vec<usize>, Vec<usize>) =
            ordered.iter().partition(|i| shots[**i].titled());
        let kept: Vec<usize> = titled.into_iter().chain(rest).take(ASK_SHOTS).collect();
        ordered
            .iter()
            .copied()
            .filter(|i| kept.contains(i))
            .collect()
    };
    let missed: Vec<String> = if groups.is_some() {
        since_groups
            .as_ref()
            .and_then(|groups| groups.get(2).cloned())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let left_out: Vec<usize> = candidates
        .iter()
        .copied()
        .filter(|i| !listed.contains(i))
        .collect();
    let named_left = left_out
        .iter()
        .filter(|i| missed.contains(&shots[**i].shot.id))
        .count();
    let changed_left = left_out.len() - named_left;
    let unchanged = shots.len() - candidates.len();
    let mut left = Vec::new();
    if changed_left > 0 {
        let word = if (changed_ids.is_some() || groups.is_some()) && !input.all {
            "more changed shot"
        } else {
            "more shot"
        };
        left.push(plural(changed_left, word));
    }
    if named_left > 0 {
        left.push(plural(named_left, "more named shot"));
    }
    if unchanged > 0 {
        left.push(format!("{unchanged} unchanged"));
    }
    let mut after = Vec::new();
    if !left.is_empty() {
        after.push(format!("{}: say \"all shots\".", left.join(" and ")));
    }
    if let Some(sound) = sound_line(
        &shots,
        &facts.film.sounds_line(),
        input.sound_files,
        input.offer_sound && input.changed.is_none(),
    ) {
        after.push(sound);
    }
    let entries: Vec<&Entry> = listed.iter().map(|i| &shots[*i]).collect();
    // The words of a drawn shot are all the person has to picture it by.
    let drawn = entries.iter().filter(|entry| entry.own().is_some()).count();
    lines.extend(fit_sentences(
        &entries,
        SHOT_TOKENS * CHARS_PER_TOKEN * (listed.len() - drawn) as f64
            + (SENTENCE_MAX * drawn) as f64,
    ));
    lines.extend(after);
    Asked {
        text: lines.join("\n"),
        listed: listed.len(),
        flagged: shots
            .iter()
            .filter(|entry| !entry.measures.flags.is_empty())
            .count(),
        total: shots.len(),
    }
}

// ---- the checkpoint --------

/// What one board checkpoint answers: its text, data and next call.
pub(crate) struct Stepped {
    pub text: String,
    pub data: Value,
    pub next: String,
}

/// What a checkpoint call gives beside the project.
pub(crate) struct Given<'a> {
    pub all: bool,
    pub fresh: Option<&'a str>,
    pub words: &'a Value,
    pub sound_files: bool,
    pub client: Option<&'a str>,
    /// The findings called fine (waivedLine over the waivers in use), or "".
    pub waived: &'a str,
    /// The clips' spoken lines when none is heard (unheard_lines_line), or "".
    pub heard: &'a str,
    /// The board's media files by src, for the move_needed refusal (shotFileNames).
    pub names: &'a std::collections::HashMap<String, String>,
    /// The size of each distinct video file the video places (footage_sizes), for the shape line.
    pub footage: &'a [(f64, f64)],
    /// The style frame's facts (style_frame_for) when it was drawn, kept on the board round.
    pub style_frame: Option<&'a Value>,
}

/// The board stop's shape question for this state and board:
/// the frame is the board's, and `shapeFollowed` is kept on the state when kino gave the
/// scene its footage's shape at the first import.
fn board_shape(state: &AgentState, facts: &Facts, given: &Given) -> Option<(String, Value)> {
    let followed = state
        .extra
        .get("shapeFollowed")
        .is_some_and(|value| !value.is_null() && *value != Value::Bool(false));
    shape_ask(state.brief.as_ref(), facts.frame, given.footage, followed)
}

/// The bans the agent guessed, as the board stop asks about them:
/// the brief's `never` line when it is not the person's, and the style spec's avoids
/// unless they are the person's quoted words. Empty when every ban is the person's.
pub(crate) fn guessed_bans(brief: Option<&Value>) -> Vec<String> {
    let Some(brief) = brief else {
        return Vec::new();
    };
    let mut bans = Vec::new();
    let never = &brief["fields"]["never"];
    if let Some(text) = never["text"].as_str().filter(|text| !text.is_empty())
        && never["by"] != "you"
        && !says_none(text)
    {
        bans.push(format!("never: {text}"));
    }
    if let Some(style) = crate::check_facts::style_context(&brief["style"])
        && !style.avoids_by_you
        && !style.avoids.is_empty()
    {
        bans.push(format!("avoids: {}", style.avoids.join(", ")));
    }
    bans
}

// ---- the shape the video guessed against its footage's -------

const ASPECTS: [(&str, f64); 10] = [
    ("16:9", 16.0 / 9.0),
    ("9:16", 9.0 / 16.0),
    ("1:1", 1.0),
    ("4:5", 4.0 / 5.0),
    ("5:4", 5.0 / 4.0),
    ("4:3", 4.0 / 3.0),
    ("3:4", 3.0 / 4.0),
    ("3:2", 3.0 / 2.0),
    ("2:3", 2.0 / 3.0),
    ("21:9", 21.0 / 9.0),
];

// Math.round: halves round up.
fn round_half_up(value: f64) -> i64 {
    (value + 0.5).floor() as i64
}

/// The nearest common aspect ("16:9"), or the ratio itself ("2.10:1") when none is within 4%.
pub(crate) fn aspect_label(width: f64, height: f64) -> String {
    let ratio = width / height;
    let off = |value: f64| (ratio / value).ln().abs();
    let (name, value) = ASPECTS
        .iter()
        .copied()
        .reduce(|best, entry| {
            if off(entry.1) < off(best.1) {
                entry
            } else {
                best
            }
        })
        .unwrap_or(ASPECTS[0]);
    if off(value) <= 0.04 {
        name.to_string()
    } else {
        format!("{ratio:.2}:1")
    }
}

/// The shape more than half of the footage files share: its name, how
/// many files have it, of how many, and a size of the most common aspect among them.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Majority {
    pub shape: &'static str,
    pub count: usize,
    pub of: usize,
    pub example: (f64, f64),
}

/// None for no footage, a tie or a three-way split. Ties between counts go to the first seen.
pub(crate) fn majority_shape(sizes: &[(f64, f64)]) -> Option<Majority> {
    let list: Vec<(&'static str, f64, f64)> = sizes
        .iter()
        .filter(|(width, height)| *width > 0.0 && *height > 0.0)
        .map(|&(width, height)| {
            (
                kino_blocks::footage_plan::layout::shape_of(width, height),
                width,
                height,
            )
        })
        .collect();
    // Counts in first-seen order; the first of the largest wins, as a stable sort does.
    fn most<K: PartialEq + Clone>(keys: impl Iterator<Item = K>) -> Option<(K, usize)> {
        let mut counts: Vec<(K, usize)> = Vec::new();
        for key in keys {
            match counts.iter_mut().find(|(seen, _)| *seen == key) {
                Some(entry) => entry.1 += 1,
                None => counts.push((key, 1)),
            }
        }
        counts
            .into_iter()
            .reduce(|best, entry| if entry.1 > best.1 { entry } else { best })
    }
    let (shape, count) = most(list.iter().map(|entry| entry.0))?;
    if count * 2 <= list.len() {
        return None;
    }
    let same: Vec<&(&str, f64, f64)> = list.iter().filter(|entry| entry.0 == shape).collect();
    let key = |entry: &&(&str, f64, f64)| format!("{:.2}", entry.1 / entry.2);
    let (ratio, _) = most(same.iter().map(key))?;
    let example = same.iter().find(|entry| key(entry) == ratio)?;
    Some(Majority {
        shape,
        count,
        of: list.len(),
        example: (example.1, example.2),
    })
}

/// The shape question the board stop asks: the line for the ask
/// and what the round keeps ({scene, footage, size}), or None. Asked when most footage files have
/// another shape than the video and the person has not named one; when kino gave the scene the
/// footage's shape at the first import (`followed`), the ask says so until the person answers.
pub(crate) fn shape_ask(
    brief: Option<&Value>,
    video: (f64, f64),
    footage: &[(f64, f64)],
    followed: bool,
) -> Option<(String, Value)> {
    let (width, height) = video;
    if !(width > 0.0 && height > 0.0) {
        return None;
    }
    let plays = brief.map(|brief| &brief["fields"]["plays_on"]);
    let by_you = plays.is_some_and(|plays| plays["by"] == "you");
    // A line saved before kino stored `named` is read from its quote.
    if let Some(plays) = plays.filter(|_| by_you) {
        let named = match &plays["named"] {
            Value::Null => {
                crate::brief_save::named_shape(plays["quote"].as_str().unwrap_or("")).is_some()
            }
            Value::String(shape) => !shape.is_empty(),
            Value::Bool(named) => *named,
            _ => true,
        };
        if named {
            return None;
        }
    }
    let majority = majority_shape(footage)?;
    let own = kino_blocks::footage_plan::layout::shape_of(width, height);
    let scene = aspect_label(width, height);
    let shape = aspect_label(majority.example.0, majority.example.1);
    let (count, of) = (majority.count, majority.of);
    if majority.shape == own {
        if !followed || by_you {
            return None;
        }
        return Some((
            format!(
                "Shape: {shape} like your footage ({count} of {of}). Name a shape or a place if it plays somewhere else."
            ),
            json!({ "scene": scene, "footage": shape, "size": [round_half_up(width), round_half_up(height)], "followed": true }),
        ));
    }
    let (w, h) = size_like_footage(video, majority.example);
    let size = [w, h];
    Some((
        format!(
            "Shape: {scene} ({}x{}) is my guess; your footage is {shape} ({count} of {of}). Name a shape or a place to keep {scene}; any other reply makes it {shape} like the footage.",
            round_half_up(width),
            round_half_up(height)
        ),
        json!({ "scene": scene, "footage": shape, "size": size }),
    ))
}

/// The footage example's shape at the scene's long edge: 1080x1920
/// over 1920x1080 footage gives 1920x1080.
pub(crate) fn size_like_footage(own: (f64, f64), example: (f64, f64)) -> (i64, i64) {
    let scale = own.0.max(own.1) / example.0.max(example.1);
    (
        round_half_up(example.0 * scale),
        round_half_up(example.1 * scale),
    )
}

/// A frame of `shape` at the scene's long edge: portrait 9:16, landscape
/// 16:9, square 1:1.
pub(crate) fn size_of_shape(own: (f64, f64), shape: &str) -> (i64, i64) {
    let long = own.0.max(own.1);
    let short = round_half_up(long * 9.0 / 16.0);
    let long = round_half_up(long);
    match shape {
        "portrait" => (short, long),
        "landscape" => (long, short),
        _ => (long, long),
    }
}

/// The ops that give the scene `size` and re-frame each of its footage shots:
/// [update_scene, frame_shot], or [update_scene] with no video layer. `scene_id` names the scene
/// when the project has several; `ref_of` names a layer (the service's unique code, since two
/// clips may share a name).
pub(crate) fn follow_ops(
    scene: &kino_schema::Scene,
    size: (i64, i64),
    scene_id: Option<&str>,
    ref_of: impl Fn(&kino_schema::Layer) -> String,
) -> Vec<Value> {
    let layers: Vec<String> = scene
        .layers
        .iter()
        .filter(|layer| {
            layer.layer_type == LayerType::Video && kino_audio_plan::common::layer_enabled(layer)
        })
        .map(ref_of)
        .collect();
    let mut update =
        json!({ "op": "update_scene", "properties": { "width": size.0, "height": size.1 } });
    if let Some(id) = scene_id {
        update["sceneId"] = json!(id);
    }
    let mut ops = vec![update];
    if !layers.is_empty() {
        ops.push(json!({ "op": "frame_shot", "layers": layers }));
    }
    ops
}

/// The size of each distinct video file the video places, from its library record; with no video
/// layer placed yet, the project's own video files. A screen
/// recording is shaped by the screen, so it is left out.
pub(crate) fn footage_sizes(svc: &AgentService, doc: &Document) -> Vec<(f64, f64)> {
    let ids: HashSet<String> = doc
        .scenes
        .iter()
        .filter(|scene| !scene.is_component)
        .flat_map(|scene| &scene.layers)
        .filter(|layer| {
            layer.layer_type == LayerType::Video
                && !layer.src.is_empty()
                && kino_audio_plan::common::layer_enabled(layer)
        })
        .filter_map(|layer| kino_store::parse_media_source(&layer.src).map(|src| src.id))
        .collect();
    let Ok(records) = svc.media().read_all_records() else {
        return Vec::new();
    };
    let number = |record: &kino_store::MediaRecord, key: &str| {
        record.extra.get(key).and_then(Value::as_f64).unwrap_or(0.0)
    };
    records
        .iter()
        .filter(|record| {
            let wanted = if ids.is_empty() {
                kino_store::media_allowed_in(record, &doc.id)
                    && record
                        .mime
                        .as_deref()
                        .is_some_and(|mime| mime.starts_with("video/"))
            } else {
                ids.contains(&record.id)
            };
            // Truthy field check: a true flag, non-empty name, or nonzero number marks a recording.
            let recording = record
                .extra
                .get("recording")
                .is_some_and(|value| match value {
                    Value::Null | Value::Bool(false) => false,
                    Value::String(text) => !text.is_empty(),
                    Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0),
                    _ => true,
                });
            wanted && !recording && number(record, "width") > 0.0 && number(record, "height") > 0.0
        })
        .map(|record| (number(record, "width"), number(record, "height")))
        .collect()
}

// "none" or "none said", any case, with trailing punctuation (/^\s*none( said)?\W*$/i).
fn says_none(text: &str) -> bool {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let core = text
        .trim_start()
        .trim_end_matches(|c: char| !word(c))
        .to_ascii_lowercase();
    core == "none" || core == "none said"
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub(crate) fn ask_next(id: &str, rev: u64) -> String {
    format!(
        "it waits in kino (Approve, Approve with note, Redo): tell the person in one line, then notes {{action:\"wait\", id:\"{id}\"}}. A reply in chat instead: notes {{action:\"answer\", id:\"{id}\", rev:{rev}, words, read_as}}. Only when your task says nobody can answer: read_as:\"no_person\", with that line of it as words."
    )
}

/// A line the full check kept for revision `rev` (`cropLine` and `askLine` when
/// `checked.rev` matches the stop's revision), or "".
pub(crate) fn checked_line(state: &AgentState, rev: u64, key: &str) -> String {
    state
        .checked
        .as_ref()
        .filter(|checked| checked["rev"].as_u64() == Some(rev))
        .and_then(|checked| checked[key].as_str())
        .unwrap_or("")
        .to_string()
}

/// The ask of a round (boardWaiting): keeps the ask without all on the round, with the board's
/// counts and the shot ids it showed, and answers waiting_for_you with the ask asked for.
fn board_waiting(
    state: &mut AgentState,
    index: usize,
    board: &Board,
    facts: &Facts,
    given: &Given,
) -> Stepped {
    let round = state.stops[index].clone();
    let id = round["id"].as_str().unwrap_or("").to_string();
    let rev = round["rev"].as_u64().unwrap_or(0);
    let fields = state.brief.as_ref().map(|brief| &brief["fields"]);
    let text_of = |name: &str| {
        fields
            .and_then(|fields| fields[name]["text"].as_str())
            .filter(|text| !text.is_empty())
    };
    let redone: Option<Redone> = serde_json::from_value(round["redone"].clone()).ok();
    let offer_sound = round["offerSound"] == true;
    let fresh = round["fresh"]
        .as_str()
        .or(offer_sound.then_some("not reported"));
    let changed = (!round["changed"].is_null()).then_some(&round["changed"]);
    let bans = guessed_bans(state.brief.as_ref());
    let pick = crate::treatments::pick_lines(state.brief.as_ref(), state.extra.get("origin"));
    let shape = board_shape(state, facts, given).map_or(String::new(), |(line, _)| line);
    let crops = checked_line(state, rev, "cropLine");
    let ask = checked_line(state, rev, "askLine");
    let input = AskInput {
        bans: &bans,
        shape: &shape,
        crops: &crops,
        ask: &ask,
        waived: given.waived,
        heard: given.heard,
        pick: &pick,
        id: &id,
        facts,
        message: text_of("message"),
        idea: text_of("idea"),
        sound_files: given.sound_files,
        offer_sound,
        all: false,
        changed,
        fresh,
        redone: redone.as_ref(),
    };
    let held = round["held"] == true;
    let told = |mut asked: Asked| {
        if held {
            asked.text = format!("{}\n{HELD_LINE}", asked.text);
        }
        asked
    };
    let kept = told(board_ask(board, &input));
    let shown = if given.all {
        Some(told(board_ask(board, &AskInput { all: true, ..input })))
    } else {
        None
    };
    let counts = json!({ "rev": board.rev, "shots": kept.total, "listed": kept.listed, "flagged": kept.flagged });
    let stored = &mut state.stops[index];
    stored["question"] = json!(kept.text);
    stored["board"] = counts.clone();
    stored["shown"] = json!(board.shots.iter().map(|shot| &shot.id).collect::<Vec<_>>());
    let (ask, listed, flagged) = match &shown {
        Some(shown) => (shown.text.clone(), shown.listed, shown.flagged),
        None => (kept.text.clone(), kept.listed, kept.flagged),
    };
    let mut counts = counts;
    counts["listed"] = json!(listed);
    counts["flagged"] = json!(flagged);
    waiting_answer(&id, rev, &ask, Some(counts), &round["styleFrame"])
}

/// A checkpoint sent while another stop (`round`) waits: that one first.
pub(crate) fn other_waits(round: &Value) -> Stepped {
    let id = round["id"].as_str().unwrap_or("");
    let kind = round["kind"].as_str().unwrap_or("");
    let label = crate::stops::label_of(kind);
    let wait = format!("notes {}", json!({ "action": "wait", "id": id }));
    let next = format!(
        "Nothing was changed. {id} ({label}) waits for the person in kino: {wait}. Reads, look, check and notes still work."
    );
    Stepped {
        text: next.clone(),
        data: json!({ "waiting": id, "kind": kind, "next": next }),
        next: wait,
    }
}

/// A waiting board's answer (waitingAnswer). A round with a style frame (`frame`, the facts
/// style_frame_facts kept on it) says it goes with the ask, no question about it.
fn waiting_answer(id: &str, rev: u64, ask: &str, board: Option<Value>, frame: &Value) -> Stepped {
    let next = ask_next(id, rev);
    let mut data = json!({ "status": "waiting_for_you", "id": id, "kind": "board", "rev": rev, "ask": ask, "offer": [], "next": next });
    if let Some(board) = board {
        data["board"] = board;
    }
    let mut frame_line = String::new();
    if frame.is_object() {
        data["styleFrame"] = json!({ "shot": frame["shot"], "type": frame["type"] });
        frame_line = format!(
            "\nstyle frame ({}): attached; send it with the ask, no question about it.",
            frame["type"].as_str().unwrap_or("")
        );
    }
    Stepped {
        text: format!(
            "waiting_for_you {id} board \u{b7} rev {rev}\nask:\n{ask}{frame_line}\nstep: {next}"
        ),
        data,
        next: format!("notes {}", json!({ "action": "wait", "id": id })),
    }
}

/// The storyboard checkpoint on the agent state (one write): closes a waiting round that no
/// longer stands, skips a short video, re-asks a waiting board, refuses while another stop waits,
/// then boardCheckpoint.
pub(crate) fn checkpoint_step(
    state: &mut AgentState,
    settings: &DashboardSettings,
    doc: &Document,
    rev: u64,
    work: &str,
    given: &Given,
) -> Result<Stepped, Refusal> {
    let closed = crate::stops::settle_waiting(state, settings, Some(doc), rev, Some(work));
    let (skip_under, allowed, by) = crate::stops::stop_rule(state, settings, "board");
    let seconds = doc
        .scenes
        .iter()
        .map(|scene| scene.duration)
        .fold(0.0, f64::max);
    if let Some(under) = skip_under.filter(|under| seconds < *under as f64) {
        let no_longer = closed
            .as_ref()
            .filter(|round| round["kind"] == "board")
            .and_then(|round| round["id"].as_str())
            .map(|id| format!(" {id} no longer waits."))
            .unwrap_or_default();
        let reason = format!("under {under} s");
        return Ok(Stepped {
            text: format!(
                "board skipped: this video is {} s, {reason}.{no_longer}",
                sec(seconds)
            ),
            data: json!({ "status": "skipped", "kind": "board", "reason": reason }),
            next: String::new(),
        });
    }
    if !crate::viewer::has_brief(state) {
        return Err(Refusal::new(
            "brief_first",
            "Save the brief first (library guide direction): a stop checks the work against it.",
        ));
    }
    let facts = Facts::of(doc);
    if let Some(index) = state
        .stops
        .iter()
        .rposition(|round| round["status"] == "waiting")
    {
        // A storyboard asked again while it waits carries this revision's style frame.
        if state.stops[index]["kind"] == "board"
            && let Some(frame) = given.style_frame
        {
            state.stops[index]["styleFrame"] = frame.clone();
        }
        let round = &state.stops[index];
        let id = round["id"].as_str().unwrap_or("").to_string();
        let kind = round["kind"].as_str().unwrap_or("").to_string();
        if kind == "board" {
            let Some(board) = doc
                .board
                .as_ref()
                .filter(|_| given.all || given.fresh.is_some())
            else {
                let ask = round["question"]
                    .as_str()
                    .or_else(|| round["ask"].as_str())
                    .unwrap_or("")
                    .to_string();
                let board = (!round["board"].is_null()).then(|| round["board"].clone());
                return Ok(waiting_answer(
                    &id,
                    round["rev"].as_u64().unwrap_or(rev),
                    &ask,
                    board,
                    &round["styleFrame"],
                ));
            };
            if let Some(fresh) = given.fresh {
                state.stops[index]["fresh"] = json!(fresh);
            }
            return Ok(board_waiting(state, index, board, &facts, given));
        }
        return Ok(other_waits(round));
    }
    board_checkpoint(state, doc, rev, work, given, &facts, (allowed, by))
}

fn board_checkpoint(
    state: &mut AgentState,
    doc: &Document,
    rev: u64,
    work: &str,
    given: &Given,
    facts: &Facts,
    (allowed, by): (bool, &str),
) -> Result<Stepped, Refusal> {
    let Some(board) = doc.board.as_ref() else {
        return Err(Refusal::new(
            "board_first",
            "Save the storyboard first: edit {ops:[{op:\"board\", music, shots}]} (library {topic:\"op\", name:\"board\"}; library guide storyboard).",
        ));
    };
    if let Some((message, end)) = crate::board_op::coverage_now(doc) {
        let call = end.map(|end| format!("edit {{ops:[{{op:\"board\", end:{}}}]}}", num(end)));
        let then = match &call {
            Some(call) => format!("One call that does it: {call}, then ask again."),
            None => "Fix the board (edit board), then ask again.".to_string(),
        };
        let mut refused = Refusal::new("board_gap", format!("{message} {then}"));
        if let Some(call) = call {
            refused = refused.with("call", json!(call));
        }
        return Err(refused);
    }
    if let Some(index) = crate::board::active_approval(state)
        && let Ok(approval) =
            serde_json::from_value::<crate::board::FrozenBoard>(state.boards[index].clone())
        && approval.lapsed.is_none()
    {
        let round = state
            .stops
            .iter()
            .find(|round| round["id"] == approval.stop.as_str())
            .cloned()
            .unwrap_or(Value::Null);
        let logged = approval.revisions.len();
        let approved_rev = approval.rev.unwrap_or(0);
        let since = if approved_rev == rev {
            "nothing changed since".to_string()
        } else {
            format!(
                "board changes since are within kino's tolerances ({} logged)",
                plural(logged, "revision")
            )
        };
        let revisions: Vec<&str> = approval
            .revisions
            .iter()
            .skip(logged.saturating_sub(8))
            .map(|entry| entry.line.as_str())
            .collect();
        return Ok(Stepped {
            text: format!(
                "{} board passed at rev {approved_rev} ({}); {since}. Go on.",
                approval.stop,
                crate::stop_answer::how_passed(&round)
            ),
            data: json!({ "status": "passed", "id": approval.stop, "kind": "board", "rev": approved_rev, "revisions": revisions }),
            next: String::new(),
        });
    }
    let spine = state.brief.as_ref().map(|brief| &brief["style"]["spine"]);
    if let Some((message, shots)) =
        crate::move_picks::moves_needed(&board.shots, given.names, spine)
    {
        return Err(
            Refusal::new("move_needed", format!("board refused: {message}"))
                .with("shots", json!(shots)),
        );
    }
    let open = &board.open;
    let words = match given.words {
        Value::Null => None,
        Value::String(words)
            if !words.trim().is_empty()
                && words.chars().count() <= crate::stop_answer::WORDS_LIMIT =>
        {
            Some(words.trim())
        }
        _ => {
            return Err(Refusal::new(
                "bad_input",
                format!(
                    "words is the person's reply to the board's open items, word for word (1\u{2013}{} characters).",
                    crate::stop_answer::WORDS_LIMIT
                ),
            ));
        }
    };
    if words.is_some() && open.is_empty() {
        return Err(Refusal::new(
            "bad_input",
            "words goes with the board's open items, and this board has none: ask without words.",
        ));
    }
    if let Some(theirs) = words
        && crate::treatments::leaves_it_to_you(theirs)
    {
        let input = json!({ "id": "board", "words": theirs });
        return crate::stop_answer::your_call_answer(state, &input, open, given.client).map(
            |answered| Stepped {
                text: answered.text,
                data: answered.data,
                next: answered
                    .next_call
                    .as_ref()
                    .map(crate::brief_save::call_text)
                    .unwrap_or_default(),
            },
        );
    }
    if !open.is_empty() {
        let left = state
            .left_to_agent
            .as_ref()
            .is_some_and(|left| left["open"] == json!(open));
        let message = if left {
            format!(
                "They left these to you (\"your call\"): {}",
                crate::stop_answer::DECIDE_BOARD
            )
        } else if words.is_some() {
            "Their words do not say \"your call\": fold their answers into the board (edit board), then ask again: notes checkpoint {id:\"board\", fresh}.".to_string()
        } else {
            format!(
                "The board has {}: ask the person in one message, fold their answers into the board (edit board, open emptied), then ask again: notes checkpoint {{id:\"board\", fresh}}. If they say \"your call\", send their words: notes {{action:\"checkpoint\", id:\"board\", words}}.",
                plural(open.len(), "open item")
            )
        };
        return Err(Refusal::new("open_items", message)
            .with("open_items", json!(open.len()))
            .with("open", json!(open)));
    }
    let id = format!("C{}", state.next_stop.max(1));
    let at = now_iso();
    let client = given.client.map_or(Value::Null, |client| json!(client));
    if allowed && !crate::stops::for_the_person(state, "board") {
        state.next_stop = state.next_stop.max(1) + 1;
        state.stops.push(json!({
            "id": id, "kind": "board", "status": "allowed", "question": "", "askedAt": at,
            "rev": rev, "workPrint": work, "client": client, "allowedBy": by, "allowedAt": at,
            "offer": [],
        }));
        let frozen_by = crate::stops::frozen_by(by);
        crate::board::freeze_board(state, doc, &id, frozen_by);
        let (who, passed_by) = if by == crate::stops::BY_AUTO {
            ("Auto mode", "Auto mode")
        } else {
            ("the person's settings", "their settings")
        };
        let next =
            format!("say in one line that the storyboard passed by {passed_by}, then build.");
        return Ok(Stepped {
            text: format!(
                "{id} board allowed ({who}): kino keeps this board as the approved one.\nstep: {next}"
            ),
            data: json!({ "status": "allowed", "id": id, "kind": "board", "rev": rev, "by": frozen_by, "next": next }),
            next: String::new(),
        });
    }
    let changed = lapsed_changes(state, doc);
    let redone = redone_since(state, doc);
    let offer_sound = !state.stops.iter().any(|round| round["kind"] == "board");
    let mut round = json!({
        "id": id, "kind": "board", "status": "waiting", "question": "", "askedAt": at, "rev": rev,
        "workPrint": work, "client": client, "offer": [],
    });
    // The shape question's facts, so the person's answer can be saved as plays_on.
    if let Some((_, shape)) = board_shape(state, facts, given) {
        round["shape"] = shape;
    }
    if allowed {
        round["held"] = json!(true);
    }
    if let Some(changed) = changed {
        round["changed"] = changed;
    }
    if let Some(redone) = redone {
        round["redone"] = serde_json::to_value(redone).unwrap_or(Value::Null);
    }
    if let Some(fresh) = given.fresh {
        round["fresh"] = json!(fresh);
    }
    if offer_sound {
        round["offerSound"] = json!(true);
    }
    if let Some(frame) = given.style_frame {
        round["styleFrame"] = frame.clone();
    }
    state.next_stop = state.next_stop.max(1) + 1;
    state.stops.push(round);
    if state.stops.len() > kino_store::MAX_STOPS {
        let excess = state.stops.len() - kino_store::MAX_STOPS;
        state.stops.drain(0..excess);
    }
    let index = state.stops.len() - 1;
    Ok(board_waiting(state, index, board, facts, given))
}

/// Whether the person sent sound files for this video: an
/// audio file of the library allowed in this project that no layer plays.
fn sound_files_for(svc: &AgentService, doc: &Document) -> bool {
    let playing: HashSet<&str> = doc
        .scenes
        .iter()
        .flat_map(|scene| &scene.layers)
        .filter(|layer| layer.layer_type == LayerType::Audio)
        .map(|layer| layer.src.as_str())
        .collect();
    let Ok(records) = svc.media().read_all_records() else {
        return false;
    };
    records.iter().any(|record| {
        let src = record
            .src
            .clone()
            .unwrap_or_else(|| format!("/api/media/{}", record.id));
        record
            .mime
            .as_deref()
            .is_some_and(|mime| mime.starts_with("audio/"))
            && kino_store::media_allowed_in(record, &doc.id)
            && !playing.contains(src.as_str())
    })
}

/// The storyboard ask's style frame: the facts and the picture
/// of the picked type direction (style.type, else the picked treatment's) over the first footage
/// shot, saved in the look cache, or None: no board, no footage, no picked type, no face or words
/// to show, or the still did not draw.
pub(crate) async fn style_frame_for(
    svc: &AgentService,
    project_id: &str,
    rev: u64,
    doc: &Document,
    state: &AgentState,
) -> Option<(Value, std::path::PathBuf)> {
    let board = doc.board.as_ref().filter(|board| !board.shots.is_empty())?;
    let brief = state.brief.as_ref()?;
    let direction = match brief["style"]["type"].as_str() {
        Some(direction) => direction.to_string(),
        None => crate::treatments::picked_type(Some(&brief["treatments"]))?,
    };
    let mut records = std::collections::HashMap::new();
    for shot in &board.shots {
        if shot.media == "none" || records.contains_key(&shot.media) {
            continue;
        }
        let found = kino_ops::components::media_id_from_source(&shot.media)
            .filter(|id| svc.media().media_path(id).exists())
            .and_then(|id| svc.media().read_record(&id).ok().flatten())
            .map(|record| crate::board_look::FileFacts::of(&record));
        records.insert(shot.media.clone(), found);
    }
    let facts = crate::board_look::style_frame_facts(
        board,
        &direction,
        &records,
        &brief["style"]["fonts"],
        brief["fields"]["message"]["text"].as_str(),
    )?;
    let shot = board.shots.iter().find(|shot| facts["shot"] == shot.id)?;
    let record = records.get(&shot.media).cloned().flatten();
    let media = crate::stage_media::StageMedia::new(svc.media());
    let data_dir = svc.config().data_dir.clone();
    let (project, doc, drawn) = (project_id.to_string(), doc.clone(), facts.clone());
    let path = tokio::task::spawn_blocking(move || {
        let image =
            crate::board_look::draw_style_frame(&media, &doc, &drawn, record.as_ref()).ok()?;
        crate::look::cache_picture(&data_dir, &project, "style", rev, &image).ok()
    })
    .await
    .ok()
    .flatten()?;
    Some((facts, path))
}

/// notes {action:"checkpoint", id:"board"}: the storyboard stop.
pub(crate) async fn notes_checkpoint(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let fresh = match &input["fresh"] {
        Value::Null => None,
        Value::String(fresh) if fresh == "ran" || fresh == "skipped" => Some(fresh.as_str()),
        _ => {
            return Ok(ToolResponse::error(
                "bad_input",
                "fresh is \"ran\" (a second agent checked the board) or \"skipped\" (your app cannot start one).",
            ));
        }
    };
    let entry = svc
        .store()
        .get_project_readonly(project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;
    let doc = entry.document.as_ref();
    let work = crate::stops::work_print(doc);
    let settings = svc.dashboard_state().settings();
    // The sound files matter only on the video's first board ask with no sound on any shot.
    let before = svc.agent_state().read(project_id).await?;
    let first_ask = !before.stops.iter().any(|round| round["kind"] == "board");
    let silent = doc.board.as_ref().is_some_and(|board| {
        board
            .shots
            .iter()
            .all(|shot| matches!(shot.sound, BoardSound::None(_)))
    });
    let sound_files = first_ask && silent && sound_files_for(svc, doc);
    let waived = crate::final_gates::waived_line(&crate::final_gates::live_waivers(
        svc,
        project_id,
        entry.revision,
        doc,
        &before,
    ));
    // Each shot's file name: move_needed offers a screen recording UI moves.
    let mut names = std::collections::HashMap::new();
    for shot in doc.board.iter().flat_map(|board| &board.shots) {
        if shot.media == "none" || names.contains_key(&shot.media) {
            continue;
        }
        if let Some(record) = kino_store::parse_media_source(&shot.media)
            .and_then(|src| svc.media().read_record(&src.id).ok().flatten())
            && let Some(name) = record.name
        {
            names.insert(shot.media.clone(), name);
        }
    }
    // The lines the video's clips say, from saved transcripts, for the one "none is heard" line.
    let heard = crate::check_facts::video_scene(doc)
        .map(|scene| {
            let codes =
                crate::refs::assign_codes(&before.codes, doc, &std::collections::BTreeMap::new());
            let lines: Vec<(String, String, f64, bool)> = crate::check_facts::heard_scene_lines(
                svc,
                doc,
                before.brief.as_ref(),
                scene,
                &codes,
            )
            .into_iter()
            .map(|(line, heard)| (line.layer, line.text, line.from, heard))
            .collect();
            unheard_lines_line(&lines)
        })
        .unwrap_or_default();
    let footage = footage_sizes(svc, doc);
    // Drawn before the ask, so a still that does not draw only leaves the frame out.
    let style = style_frame_for(svc, project_id, entry.revision, doc, &before).await;
    let given = Given {
        style_frame: style.as_ref().map(|(facts, _)| facts),
        all: input["all"] == true,
        fresh,
        words: &input["words"],
        sound_files,
        client: caller.client.as_deref(),
        waived: &waived,
        heard: &heard,
        names: &names,
        footage: &footage,
    };
    let (stepped, created, gone_on) = svc
        .agent_state()
        .update(project_id, |state| {
            let before = state.next_stop;
            let stepped = checkpoint_step(state, &settings, doc, entry.revision, &work, &given);
            let created = (state.next_stop != before)
                .then(|| state.stops.last().cloned())
                .flatten();
            let gone_on = stepped.as_ref().ok().and_then(|stepped| {
                let found = (entry.revision, doc);
                crate::nobody::answer_for(state, stepped, found, &work, given.client)
            });
            (stepped, created, gone_on)
        })
        .await?;
    if let Some((answered, after)) = gone_on {
        return Box::pin(crate::stop_answer::finish_answer(
            svc,
            project_id,
            caller,
            answered,
            Some(after),
            Some(entry),
        ))
        .await;
    }
    match stepped {
        Ok(mut stepped) => {
            // A waiting storyboard with a style frame attaches the still.
            if stepped.data["status"] == "waiting_for_you"
                && stepped.data["styleFrame"].is_object()
                && let Some((_, path)) = &style
            {
                stepped
                    .text
                    .push_str(&format!("\nimage {}", path.display()));
                let mut image = json!({ "path": path, "mime": "image/jpeg" });
                if input["inline"] != false
                    && let Ok(bytes) = std::fs::read(path)
                {
                    use base64::Engine as _;
                    image["data"] = json!(base64::engine::general_purpose::STANDARD.encode(bytes));
                }
                stepped.data["images"] = json!([image]);
            }
            let mut response = ToolResponse::ok(stepped.data, stepped.text);
            if !stepped.next.is_empty() {
                response = response.with_next(stepped.next);
            }
            if let Some(stop) = created {
                let event = crate::notes::emit_project_event(
                    svc,
                    project_id,
                    json!({ "type": "stop_created", "projectId": project_id, "stop": stop }),
                )
                .await;
                response = response.with_events(vec![event]);
            }
            Ok(response)
        }
        Err(refused) => Ok(crate::notes::refusal_response(refused)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_shots_need_a_move_that_fits_and_muted_lines_are_named() {
        let shot = |id: &str, cue: f64, media: &str, why: &str, text: Value| {
            serde_json::from_value::<BoardShot>(json!({
                "id": id, "cue": cue, "dur": 2, "pacing": "beat_cut", "media": media, "in": 0,
                "crop": "whole", "subject": "none", "follow": "steady", "text": text,
                "sound": "none", "why": why }))
            .unwrap()
        };
        let name = json!({ "text": "Meet Pip", "family": "Inter", "weight": 700, "size": 80, "y": 0.5, "fill": "#fff" });
        let shots = vec![
            shot("S1", 0.0, "clip.mp4", "a phone in hand", json!("none")),
            shot("S2", 2.0, "m2", "the inbox", json!("none")),
            shot("S3", 4.0, "none", "the name", name),
            shot("S4", 6.0, "clip.mp4", "beat one", json!("none")),
            shot("S5", 8.0, "clip.mp4", "beat two", json!("none")),
            shot("S6", 10.0, "clip.mp4", "logo", json!("none")),
        ];
        let names = std::collections::HashMap::from([(
            "m2".to_string(),
            "Screen Recording 1.mov".to_string(),
        )]);
        let spine = json!([{ "role": "payoff", "from": 6, "to": 10 }]);
        let (message, keys) =
            crate::move_picks::moves_needed(&shots, &names, Some(&spine)).expect("refused");
        assert_eq!(keys, [1, 3, 4, 5]);
        assert!(message.starts_with("no designed move on the hook, reveal or payoff (shots 1, 3, 4, 5). Give one of shots 1, 3, 4, 5 a move of its own {kind:\"drawn\", own"));
        assert!(message.ends_with("Fits: shot 1 (hook, phone footage): transition carry into the screen (app-launch@16.4) or transition zoom-through (phone-film@7.27); shot 3 (reveal, name): type assemble (suite-ad@23.3) or type decode (agent-launch@29.73); shots 4-5 (payoff, footage): camera window-punch-in (phone-film@3.13) or camera frame reframe (agent-launch@11.25)."));
        let line = |layer: &str, text: &str, from: f64, heard: bool| {
            (layer.to_string(), text.to_string(), from, heard)
        };
        let lines = [
            line("L2", "say \"hi\"", 2.5, false),
            line("L3", "b", 4.4, false),
            line("L3", "c", 6.0, false),
        ];
        assert_eq!(
            unheard_lines_line(&lines),
            "Lines: your clips say 3 lines; none is heard (L2.3 \"say 'hi'\", L3.4 \"b\", ...)."
        );
        assert_eq!(unheard_lines_line(&[line("L2", "a", 0.0, true)]), "");
        // The shape line (shapeAsk): a split is no majority, an odd frame names its ratio, and a
        // scene kino gave the footage's shape says so until the person names one.
        assert_eq!(majority_shape(&[(1920.0, 1080.0), (1080.0, 1920.0)]), None);
        assert_eq!(aspect_label(2100.0, 1000.0), "2.10:1");
        let footage = [(1920.0, 1080.0), (1440.0, 1080.0), (1920.0, 1080.0)];
        assert_eq!(
            majority_shape(&footage).map(|m| (m.count, m.of, m.example)),
            Some((3, 3, (1920.0, 1080.0)))
        );
        assert_eq!(
            shape_ask(None, (1920.0, 1080.0), &footage, true).map(|(line, _)| line),
            Some("Shape: 16:9 like your footage (3 of 3). Name a shape or a place if it plays somewhere else.".to_string())
        );
        assert_eq!(shape_ask(None, (1920.0, 1080.0), &footage, false), None);
        let said = json!({ "fields": { "plays_on": { "text": "phone", "by": "you", "quote": "for my phone" } } });
        assert_eq!(
            shape_ask(Some(&said), (1080.0, 1920.0), &footage, false),
            None
        );
    }

    #[test]
    fn a_drawn_film_is_asked_in_the_boards_words_with_its_programs_and_made_sounds() {
        let mut doc = kino_schema::create_document();
        let program = |name: &str, from: f64, to: f64, reads: Value| {
            let mut layer = kino_schema::create_layer(LayerType::Rectangle);
            (layer.id, layer.name) = (name.to_string(), name.to_string());
            layer.animations = serde_json::from_value(json!([{
                "kind": "effect", "id": format!("fx-{name}"), "name": format!("{name} program"),
                "effect": "program", "start": from, "duration": to - from, "easing": "linear",
                "code": "fn effect() {}", "inputs": reads }]))
            .unwrap();
            layer
        };
        let mut title = kino_schema::create_layer(LayerType::Text);
        (title.id, title.name) = ("t".into(), "letters".into());
        (title.text, title.visible) = ("NINE FLOORS DOWN".into(), false);
        let mut bell = kino_schema::create_layer(LayerType::Audio);
        (bell.name, bell.src) = ("bell".into(), "media://bell.wav".into());
        bell.extra.insert("soundCode".into(), json!({}));
        let scene = &mut doc.scenes[0];
        scene.duration = 20.0;
        scene.layers = vec![
            title,
            program("floors", 0.0, 18.0, json!({})),
            program("mosaic", 18.0, 20.0, json!({ "mask": "t" })),
            bell,
        ];
        let shots: Vec<Value> = (0..10)
            .map(|i| {
                json!({ "id": format!("S{i}"), "cue": i * 2, "dur": 2, "pacing": "beat_cut",
                    "media": "none", "in": 0, "crop": "whole", "subject": "none",
                    "follow": "steady", "text": "none", "sound": "none", "why": "a floor",
                    "move": { "kind": "drawn", "own": format!("floor {i} breaks its own way") } })
            })
            .collect();
        doc.board = serde_json::from_value(json!({
            "rev": 1, "music": "none", "calls": [], "open": [], "shots": shots }))
        .unwrap();
        let facts = Facts::of(&doc);
        let input = AskInput {
            id: "C1",
            facts: &facts,
            message: None,
            idea: None,
            sound_files: false,
            offer_sound: true,
            all: false,
            changed: None,
            fresh: None,
            redone: None,
            bans: &[],
            shape: "",
            crops: "",
            ask: "",
            waived: "",
            heard: "",
            pick: &[],
        };
        let text = board_ask(doc.board.as_ref().unwrap(), &input).text;
        assert_eq!(
            line(&text, "Shot 1,").unwrap(),
            "Shot 1, 0\u{2013}2 s: floor 0 breaks its own way, drawn by floors."
        );
        // Eight of the ten are listed, the last one with its title among them.
        assert_eq!(
            line(&text, "Shot 10,").unwrap(),
            "Shot 10, 18\u{2013}20 s: floor 9 breaks its own way, drawn by mosaic from letters; \"NINE FLOORS DOWN\" drawn."
        );
        assert!(text.contains("2 more shots: say \"all shots\"."), "{text}");
        assert!(text.ends_with("\nSounds: 1 made in code (bell)."), "{text}");
        assert_eq!(
            facts.film.programs_line(),
            "Drawn by 2 programs: floors, mosaic (reads letters)."
        );
        assert_eq!(
            crate::drawn_film::made_of(&doc.scenes[0]),
            "2 GPU programs that draw the picture, no footage and no photos, 1 sound written in code"
        );
    }

    #[test]
    fn guessed_bans_skip_the_persons_own_and_a_none() {
        let brief =
            |never: Value, style: Value| json!({ "fields": { "never": never }, "style": style });
        let avoids = json!({ "avoids": ["glow", "lens flare"] });
        assert_eq!(
            guessed_bans(Some(&brief(json!({ "text": "no stock" }), avoids.clone()))),
            vec!["never: no stock", "avoids: glow, lens flare"]
        );
        let theirs = json!({ "text": "no stock", "by": "you" });
        assert_eq!(
            guessed_bans(Some(&brief(theirs, json!(null)))),
            Vec::<String>::new()
        );
        let none = json!({ "text": "None said." });
        assert_eq!(
            guessed_bans(Some(&brief(none, json!(null)))),
            Vec::<String>::new()
        );
    }

    #[test]
    fn crop_and_ask_lines_count_narrow_shots_and_name_the_shot_that_shows_it() {
        use crate::stop_lines::{ask_line, crop_counts, crop_line, record_source_look};
        use kino_schema::Scene;
        // A 16:9 file filling a 9:16 frame shows 31.6% of its width: a narrow shot.
        let mut layer = kino_schema::create_layer(LayerType::Video);
        layer.id = "clip".to_string();
        layer.src = "media://a.mp4".to_string();
        (layer.x, layer.y, layer.width, layer.height) = (-1166.67, 0.0, 3413.33, 1920.0);
        layer.media_source_duration = 10.0;
        let mut doc = kino_schema::create_document();
        let scene = &mut doc.scenes[0];
        (scene.width, scene.height, scene.duration) = (1080.0, 1920.0, 4.0);
        scene.layers = vec![layer];
        let sizes = |_: &str| Some((1920.0, 1080.0));
        let lines = |scene: &Scene, looks: &Value, samples: Vec<Value>| {
            crop_line(&crop_counts(scene, sizes, looks, |_| samples.clone()))
        };
        let no_looks = json!({});
        assert_eq!(
            lines(&doc.scenes[0], &no_looks, Vec::new()),
            "Crops: 1 of 1 shots show under 40% of their file's width: 1 not looked at."
        );
        // A face found there makes the crop fine; so does a saliency box that is not the picture.
        let face = json!({ "t": 2.0, "faces": [[0.4, 0.2, 0.1, 0.1]] });
        assert_eq!(lines(&doc.scenes[0], &no_looks, vec![face]), "");
        // A look at the source, then a part marked inside the crop: a part crop.
        let mut extra = std::collections::BTreeMap::new();
        record_source_look(
            &mut extra,
            &json!({ "layerId": "clip", "src": "media://a.mp4", "at": 2.0 }),
        );
        doc.scenes[0].layers[0].extra.insert(
            "subjectBoxes".into(),
            json!({ "src": "media://a.mp4", "boxes": [{ "at": 2.0, "box": [40, 10, 20, 30], "part": "eyes" }] }),
        );
        assert_eq!(
            lines(&doc.scenes[0], &extra["sourceLooks"], Vec::new()),
            "Crops: 1 of 1 shots show under 40% of their file's width: 1 part crop (eyes)."
        );
        // The ask: its most shared word, then the shot marked as showing it after a look.
        let origin = json!({ "words": [{ "word": "pier", "count": 2, "of": 5 }, { "word": "surf", "count": 3, "of": 5 }] });
        let looks = &extra["sourceLooks"];
        let board = [(0.0, 4.0)];
        let known = "Your ask points to \"surf\" (in 3 of 5 titles about what you asked for)";
        let ask = |scene: &Scene, waived: Option<&str>| {
            ask_line(scene, &origin, looks, Some(&board), false, waived)
        };
        assert_eq!(
            ask(&doc.scenes[0], None),
            format!("{known}: no shot is marked as showing it yet.")
        );
        doc.scenes[0].layers[0].extra.insert(
            "askShows".into(),
            json!({ "src": "media://a.mp4", "marks": [{ "at": 2.0, "what": "a surf wave" }] }),
        );
        assert_eq!(
            ask(&doc.scenes[0], None),
            format!("{known}: shot 1 shows it at 2 s.")
        );
        assert_eq!(
            ask(&doc.scenes[0], Some("the beach is closed")),
            format!("{known}: not shown, on purpose (the beach is closed).")
        );
        assert_eq!(
            ask_line(&doc.scenes[0], &origin, looks, None, true, None),
            ""
        );
        // The board stop prints the lines the check kept for its own revision only.
        let state = AgentState {
            checked: Some(json!({ "rev": 7, "cropLine": "Crops: ..." })),
            ..AgentState::default()
        };
        assert_eq!(checked_line(&state, 7, "cropLine"), "Crops: ...");
        assert_eq!(checked_line(&state, 8, "cropLine"), "");
    }

    fn line(text: &str, prefix: &str) -> Option<String> {
        text.lines()
            .find(|line| line.starts_with(prefix))
            .map(String::from)
    }

    #[test]
    fn redone_lines_name_asked_unasked_and_missed_shots() {
        let places: Vec<(String, usize)> = ["a", "b", "c", "d"]
            .iter()
            .enumerate()
            .map(|(i, id)| (id.to_string(), i + 1))
            .collect();
        let redone = Redone {
            stop: "C1".into(),
            named: vec!["b".into(), "d".into()],
            asked: vec!["b".into()],
            unasked: vec![ShotChange {
                id: "c".into(),
                what: vec!["crop".into(), "text".into(), "sound".into()],
            }],
            missed: vec!["d".into()],
            changed: vec![
                ShotChange {
                    id: "b".into(),
                    what: vec!["length".into()],
                },
                ShotChange {
                    id: "c".into(),
                    what: vec!["crop".into(), "text".into(), "sound".into()],
                },
            ],
            music: true,
            ..Redone::default()
        };
        let (lines, groups) = redone_lines(&redone, &places);
        let text = lines.join("\n");
        assert_eq!(
            line(&text, "Changed as you").as_deref(),
            Some("Changed as you asked in C1: shot 2.")
        );
        assert_eq!(
            line(&text, "Changed without").as_deref(),
            Some("Changed without being asked: shot 3 (crop, text and 1 more).")
        );
        assert_eq!(
            line(&text, "Named but").as_deref(),
            Some("Named but not changed: shot 4.")
        );
        assert_eq!(
            line(&text, "Also").as_deref(),
            Some("Also changed: the music.")
        );
        assert_eq!(
            groups,
            Some(vec![vec!["b".into()], vec!["c".into()], vec!["d".into()]])
        );
        // Named nothing: every changed shot with what changed, removed shots by their times.
        let plain = Redone {
            stop: "C1".into(),
            changed: redone.changed.clone(),
            removed: vec![RemovedShot {
                id: "z".into(),
                start: 8.0,
                end: 9.5,
            }],
            ..Redone::default()
        };
        let (lines, _) = redone_lines(&plain, &places);
        assert_eq!(
            lines,
            vec![
                "Changed since C1: shot 2 (length), shot 3 (crop, text and 1 more), the shot at 8\u{2013}9.5 s (removed)."
            ]
        );
        let (lines, groups) = redone_lines(
            &Redone {
                stop: "C1".into(),
                ..Redone::default()
            },
            &places,
        );
        assert_eq!(lines, vec!["Nothing changed since C1."]);
        assert!(groups.is_none());
    }
}
