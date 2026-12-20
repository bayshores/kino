//! The plan of a whole edit from footage (`engine/footage/plan.js`): which moments, in what
//! order, cut where, laid out how, moving how, with which transitions, captions, title, end card
//! and music. The hook first, the title over the first body shot as the music drops, the body
//! (speech in its order, pictures between, cut on beats), then the end card.

use super::cards::{Cards, card_lines, place_cards_with_hits};
use super::cuts::{EditBeats, Grid, Hit, SnapAsk, bar_at_or_after, beat_grid, snap_to_impact};
use super::input::{Clip, num, text_of, truthy};
use super::json::J;
use super::layout::{Layout, Partner, is_screen_recording, shape_of, shot_layout, subjects_in};
use super::lines::{LINE_EVERY, LinesOption, pick_lines};
use super::moments::{
    KEEP_BAR, M, Moment, face_center, marked_subject, opening_moment, rank_moments, samples_in,
};
use super::pace::{
    FREE_BEAT, Pace, Passage, Phrase, RhythmArcInput, Song, accent_times, burst_passages,
    pace_named, phrase_plan, rate_at, runs_json, runs_of, solve_rhythm_arc, song_sections,
};
use super::treatments::{
    Style, deck_tags, edit_style_with_grammar, footage_brand_with_direction, resolve_palette,
};
use super::{jmax, jmin, js_num, len16, max_of, order, round, slice16, whole};
use crate::scene::build::Seeded;
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

pub const END_CARD: f64 = 2.8;
const END_LEAD: f64 = 0.3;
const END_MARGIN: f64 = 0.02;
const TITLE_ENTERS: [&str; 6] = ["fade", "lines", "letters", "fade-up", "scale", "rise"];
const SPEECH_SHARE: f64 = 0.65;
const SPEECH_BAR: f64 = 60.0;
const SEAM: f64 = 1.0 / 30.0 + 1e-6;
const LOUD_TRANSITIONS: [&str; 2] = ["flash", "glitch-hit"];
const SOFT_TRANSITIONS: [&str; 3] = ["dissolve", "fade-black", "blur-through"];
const MIN_SHOT: f64 = 0.25;
const HOLD_MOTION: f64 = 0.3;
pub const DROP_HIT_RISE: f64 = 6.0;
const HIT: f64 = 0.5;
const FRAME: f64 = 1.0 / 30.0;
const BURST_LUMA: f64 = 0.1;
const NO_MOMENT: &str =
    "compose found no usable moment in the footage (every stretch is dark, frozen or too short).";

fn title_length_of(kind: &str) -> f64 {
    match kind {
        "push-through-type" | "headline" => 2.4,
        _ => f64::NAN,
    }
}

fn transition_length(kind: &str) -> Option<f64> {
    Some(match kind {
        "zoom-through" => 0.9,
        "whip-pan" => 0.5,
        "whip-zoom" => 0.55,
        "whip-spin" => 0.55,
        "mask-wipe" => 0.9,
        "subject-matte-wipe" | "clock-wipe" | "diamond-wipe" | "barn-wipe" => 0.65,
        "film-burn" | "light-leak" => 0.6,
        "match-motion" => 0.45,
        "dissolve" => 0.5,
        "blur-through" => 0.6,
        "fade-black" => 0.6,
        "flash" => 0.3,
        "glitch-hit" => 0.3,
        "push-transition" => 0.5,
        _ => return None,
    })
}

fn move_transition(kind: &str) -> Option<&'static str> {
    match kind {
        "zoom-through" => Some("zoom-through"),
        "whip-pan" => Some("whip-pan"),
        "whip-zoom" => Some("whip-zoom"),
        "whip-spin" => Some("whip-spin"),
        "mask-wipe" => Some("mask-through-shape"),
        "subject-matte-wipe" => Some("subject-matte-wipe"),
        "clock-wipe" | "diamond-wipe" | "barn-wipe" => Some("shape-wipe"),
        "film-burn" => Some("film-burn"),
        "light-leak" => Some("light-leak"),
        "match-motion" => Some("match-motion"),
        _ => None,
    }
}

/// `endCardSpace(room, duration)`.
pub fn end_card_space(room: Option<f64>, duration: f64) -> f64 {
    let Some(room) = room.filter(|r| *r > 0.0) else {
        return END_CARD;
    };
    jmin(
        jmax(END_CARD, round(room + END_LEAD + END_MARGIN)),
        duration / 2.0,
    )
}

fn sum(list: impl IntoIterator<Item = f64>) -> f64 {
    list.into_iter().fold(0.0, |total, value| total + value)
}

/// `curve.slice(a, b)` for whole a and b.
fn slice(curve: &[f64], a: i64, b: i64) -> &[f64] {
    let len = curve.len() as i64;
    let clamp = |i: i64| if i < 0 { (len + i).max(0) } else { i.min(len) } as usize;
    let (from, to) = (clamp(a), clamp(b));
    if to > from { &curve[from..to] } else { &[] }
}

/// `dropTime(curve, {from, to})`: (at, rise dB), or None when nothing rises 2 dB.
pub fn drop_time(curve: &[f64], from: f64, to: f64) -> Option<(f64, f64)> {
    if curve.is_empty() {
        return None;
    }
    let mean = |a: i64, b: i64| {
        let part = slice(curve, a.max(0), b.max(0));
        if part.is_empty() {
            -60.0
        } else {
            sum(part.iter().copied()) / part.len() as f64
        }
    };
    let mut best: Option<(f64, f64)> = None;
    let mut index = jmax(8.0, from * 2.0);
    let stop = jmin(curve.len() as f64 - 8.0, to * 2.0);
    while index < stop {
        let i = index as i64;
        let rise = mean(i, i + 8) - mean(i - 8, i);
        if best.is_none_or(|(_, b)| rise > b) {
            best = Some((index / 2.0, rise));
        }
        index += 1.0;
    }
    best.filter(|(_, rise)| *rise >= 2.0)
        .map(|(at, rise)| (at, round(rise)))
}

fn loudest_start(curve: &[f64], length: f64) -> f64 {
    let size = jmax(1.0, whole(length * 2.0));
    if size.is_nan() {
        return 0.0;
    }
    let size = size as usize;
    let (mut best, mut best_value) = (0usize, f64::NEG_INFINITY);
    let mut start = 0;
    while start + size <= curve.len() {
        let value = sum(curve[start..start + size].iter().copied()) / size as f64;
        if value > best_value {
            best_value = value;
            best = start;
        }
        start += 1;
    }
    best as f64 / 2.0
}

fn frames_per_drawing(clip: &Clip) -> Option<f64> {
    clip.frames_per_drawing.or(match clip.drawing {
        Some((sure, frames)) if sure >= 0.6 => frames,
        _ => None,
    })
}

fn gain_to(loud: f64, target: f64) -> f64 {
    jmin(1.0, jmax(0.08, 10f64.powf((target - loud) / 20.0)))
}

#[derive(Debug, Clone)]
pub struct Transition {
    pub kind: String,
    pub at: f64,
    pub length: Option<f64>,
    pub mv: Option<&'static str>,
    pub direction: Option<f64>,
    pub peak: Option<f64>,
}

impl Transition {
    fn to_json(&self) -> J {
        let mut out = J::obj([
            ("kind", J::from(self.kind.as_str())),
            ("at", J::Num(self.at)),
        ]);
        if let Some(length) = self.length {
            out.set("length", J::Num(length));
        }
        if let Some(mv) = self.mv {
            out.set("move", J::from(mv));
        }
        if let Some(direction) = self.direction {
            out.set("direction", J::Num(direction));
        }
        if let Some(peak) = self.peak {
            out.set("peak", J::Num(peak));
        }
        out
    }
}

#[derive(Debug, Clone)]
pub struct Camera {
    pub kind: String,
    pub amount: f64,
    pub direction: f64,
}

/// One shot of the plan.
#[derive(Debug, Clone)]
pub struct Shot {
    pub n: usize,
    pub clip: String,
    pub moment: M,
    pub in_: f64,
    pub start: f64,
    pub end: f64,
    pub speech: bool,
    pub role: &'static str,
    pub freeze_at: Option<f64>,
    pub impact: Option<[f64; 3]>,
    pub layout: Option<Layout>,
    pub focus: Option<[f64; 2]>,
    pub transition: Option<Transition>,
    pub camera: Option<Camera>,
    pub ramp: Option<J>,
    pub accents: Option<Vec<f64>>,
    pub volume: Option<f64>,
}

impl Shot {
    pub fn layout_kind(&self) -> &str {
        self.layout.as_ref().map_or("", |l| l.kind)
    }
    pub fn loose(&self) -> bool {
        self.layout.as_ref().is_some_and(|l| l.loose)
    }
    pub fn transition_kind(&self) -> Option<&str> {
        self.transition.as_ref().map(|t| t.kind.as_str())
    }

    fn to_json(&self) -> J {
        let mut out = J::obj([
            ("n", J::from(self.n)),
            ("clip", J::from(self.clip.as_str())),
            ("moment", self.moment.to_json()),
            ("in", J::Num(self.in_)),
            ("start", J::Num(self.start)),
            ("end", J::Num(self.end)),
            ("speech", J::Bool(self.speech)),
            ("role", J::from(self.role)),
        ]);
        if let Some(at) = self.freeze_at {
            out.set("freezeAt", J::Num(at));
        }
        if let Some([at, file, early]) = self.impact {
            out.set(
                "impact",
                J::obj([
                    ("at", J::Num(at)),
                    ("file", J::Num(file)),
                    ("early", J::Num(early)),
                ]),
            );
        }
        if let Some(layout) = &self.layout {
            out.set("layout", layout.json.clone());
        }
        out.set(
            "focus",
            self.focus
                .map_or(J::Null, |[x, y]| J::Arr(vec![J::Num(x), J::Num(y)])),
        );
        if let Some(transition) = &self.transition {
            out.set("transition", transition.to_json());
        }
        if let Some(camera) = &self.camera {
            out.set(
                "camera",
                J::obj([
                    ("kind", J::from(camera.kind.as_str())),
                    ("amount", J::Num(camera.amount)),
                    ("direction", J::Num(camera.direction)),
                ]),
            );
        }
        if let Some(ramp) = &self.ramp {
            out.set("ramp", ramp.clone());
        }
        if let Some(accents) = &self.accents {
            out.set("accents", J::from(accents.clone()));
        }
        if let Some(volume) = self.volume {
            out.set("volume", J::Num(volume));
        }
        out
    }
}

/// The title over the first body shot.
struct Title {
    kind: &'static str,
    text: String,
    at: f64,
    dur: f64,
    over: Option<usize>,
    enter: String,
}

/// The planner's state: what plan.js keeps in closures.
struct Planner {
    clips: Vec<Clip>,
    by_key: HashMap<String, usize>,
    voice: bool,
    pace: Option<Pace>,
    paced: bool,
    rng: Seeded,
    style: Style,
    beat: f64,
    beats: Option<EditBeats>,
    song: Option<Song>,
    locks: Vec<(f64, String)>,
    burst: Option<Passage>,
    burst_moments: HashSet<usize>,
    shots: Vec<Shot>,
    used: HashSet<usize>,
    t: f64,
    body_end: f64,
    last_index: i64,
    run_from: Option<i64>,
    phrases: Option<Vec<Phrase>>,
    pools: Vec<Vec<M>>,
    turn: usize,
}

impl Planner {
    fn clip(&self, key: &str) -> &Clip {
        &self.clips[self.by_key[key]]
    }

    fn beats(&self) -> &EditBeats {
        self.beats.as_ref().expect("beats")
    }

    fn room_of(&self, moment: &Moment) -> f64 {
        let clip = self.clip(&moment.clip);
        let until = if clip.kind == "screen" {
            f64::INFINITY
        } else {
            moment.until.unwrap_or(f64::INFINITY)
        };
        jmin(clip.end(), until) - moment.in_
    }

    fn beat_of(&self, time: f64) -> i64 {
        let beats = self.beats();
        let near = beats.index(time, false);
        if (beats.at(near) - time).abs() < 0.01 {
            near
        } else {
            beats.index(time, true)
        }
    }

    fn on_beat(&self, time: f64, least: f64) -> f64 {
        let Some(beats) = &self.beats else {
            return round(time);
        };
        let mut at = beats.next(time - 0.02);
        while at < time + least - 1e-6 {
            at = round(at + self.beat);
        }
        at
    }

    fn add_shot(
        &mut self,
        moment: M,
        start: f64,
        end: f64,
        role: &'static str,
        freeze_at: Option<f64>,
    ) {
        let mut end = end;
        let length = end - start;
        let room = self.room_of(&moment);
        if freeze_at.is_some() {
        } else if length > room && self.paced && self.song.is_none() {
            let mut index = self.beat_of(start + room);
            let beats = *self.beats();
            if beats.at(index) > start + room + 1e-6 {
                index -= 1;
            }
            let file_room = self.clip(&moment.clip).end() - moment.in_;
            if beats.at(index) > start + 0.3 {
                end = beats.at(index);
            } else if length > file_room {
                end = round(start + file_room);
            }
        } else if length > room {
            end = round(start + room);
        }
        self.used.insert(moment.id);
        self.shots.push(Shot {
            n: self.shots.len() + 1,
            clip: self.clip(&moment.clip).key.clone(),
            in_: round(moment.in_),
            start: round(start),
            end: round(end),
            speech: moment.kind == "speech" && !self.voice,
            role,
            freeze_at,
            moment,
            impact: None,
            layout: None,
            focus: None,
            transition: None,
            camera: None,
            ramp: None,
            accents: None,
            volume: None,
        });
    }

    fn in_burst(&self, time: f64) -> bool {
        self.burst
            .as_ref()
            .is_some_and(|b| time >= b.from - 1e-6 && time < b.to - 1e-6)
    }

    fn on_seam(&self, time: f64) -> bool {
        self.locks.iter().any(|(at, _)| (at - time).abs() <= SEAM)
    }

    fn section_beats(&self, time: f64) -> Option<[f64; 2]> {
        let song = self.song.as_ref()?;
        song.sections
            .iter()
            .find(|p| time >= p.from - 1e-6 && time < p.to - 1e-6)
            .or(song.sections.last())
            .map(|p| p.beats)
    }

    fn section_smooth(&self, time: f64) -> Option<bool> {
        let song = self.song.as_ref()?;
        song.sections
            .iter()
            .find(|p| time >= p.from - 1e-6 && time < p.to - 1e-6)
            .or(song.sections.last())
            .map(|p| p.smooth)
    }

    fn rest_at(&self, time: f64) -> Option<(f64, f64)> {
        let song = self.song.as_ref()?;
        song.rests
            .iter()
            .find(|r| time > r.from + 1e-6 && time < r.to - 1e-6)
            .map(|r| (r.from, r.to))
    }

    fn next_seam(&self, time: f64) -> Option<f64> {
        self.locks
            .iter()
            .find(|(at, _)| *at > time + 1e-6)
            .map(|(at, _)| *at)
    }

    fn allowed(&self, moment: &Moment) -> bool {
        if self.in_burst(self.t) {
            self.burst_moments.contains(&moment.id)
        } else {
            !self.burst_moments.contains(&moment.id)
                || self.burst.as_ref().is_some_and(|b| self.t >= b.to - 1e-6)
        }
    }

    fn next_picture(&mut self, need: f64) -> Option<M> {
        let rooms = if need > 0.0 {
            vec![need, self.beat, 0.0]
        } else {
            vec![0.0]
        };
        for room in rooms {
            for tries in 0..self.pools.len() {
                let pool = &self.pools[(self.turn + tries) % self.pools.len()];
                let found = pool
                    .iter()
                    .find(|m| {
                        !self.used.contains(&m.id)
                            && self.allowed(m)
                            && self.room_of(m) >= room - 1e-6
                    })
                    .cloned();
                if let Some(found) = found {
                    self.turn = (self.turn + tries + 1) % self.pools.len();
                    return Some(found);
                }
            }
        }
        None
    }

    fn picture_length(&mut self, moment: &Moment) -> f64 {
        let [low, high] = self.style.beats;
        let count = low + (self.rng.roll() * (high - low + 1.0)).floor();
        let busy = if moment.motion.unwrap_or(0.0) > 0.25 {
            1.0
        } else {
            0.0
        };
        jmax(self.beat * jmax(1.0, count - busy), 1.2)
    }

    fn planned_end(&mut self, time: f64) -> f64 {
        let index = self.beat_of(time);
        let beats = *self.beats();
        let pace = self.pace.expect("pace");
        let run_from = match self.run_from {
            Some(run) => run,
            None => {
                let mut run = index;
                while !beats.is_downbeat(run) {
                    run += 1;
                }
                self.run_from = Some(run);
                run
            }
        };
        if self.phrases.is_none() {
            let count = (self.last_index - run_from).max(1);
            let beat_times: Vec<f64> = (0..=count).map(|i| beats.at(run_from + i)).collect();
            let sections = self
                .song
                .as_ref()
                .map_or(&[][..], |s| s.sections.as_slice());
            let seed = ((self.last_index as u32) ^ (run_from as u32).wrapping_mul(31))
                .wrapping_add(if pace.line_name() == "velocity" { 2 } else { 1 });
            let arc = solve_rhythm_arc(&RhythmArcInput {
                pace: pace.line_name(),
                total_beats: count,
                beats_per_bar: 4,
                beat_times: &beat_times,
                onsets: &[],
                sections,
                seed,
            });
            self.phrases = Some(if arc.is_empty() {
                phrase_plan(pace.line_name(), count)
            } else {
                arc
            });
        }
        if index < run_from {
            let to = jmin(
                jmin(index as f64 + pace.beats, run_from as f64),
                self.last_index as f64,
            );
            return beats.at(to as i64);
        }
        let (rate, until) = rate_at(self.phrases.as_deref().unwrap_or(&[]), index - run_from)
            .unwrap_or((f64::NAN, 0));
        let to = jmin(
            jmin(index as f64 + rate, (run_from + until) as f64),
            self.last_index as f64,
        );
        beats.at(to as i64)
    }

    fn safe_cut(&self, end: f64) -> bool {
        if self.on_seam(end) {
            return true;
        }
        if self.rest_at(end).is_some() {
            return false;
        }
        if let Some(seam) = self.next_seam(end)
            && seam - end < MIN_SHOT
        {
            return false;
        }
        self.body_end - end >= MIN_SHOT
    }

    fn settle(&self, time: f64, end: f64, low: f64) -> f64 {
        let mut end = end;
        if let Some(seam) = self.next_seam(time)
            && end > seam - jmax(MIN_SHOT, low * self.beat * 0.5)
        {
            end = seam;
        }
        if let Some((_, to)) = self.rest_at(end) {
            end = to;
        }
        if self.body_end - end < MIN_SHOT {
            end = self.body_end;
        }
        round(end)
    }

    fn seam_cut(&self, time: f64, count: f64) -> f64 {
        let song = self.song.as_ref().expect("song");
        if let Some(rest) = song
            .rests
            .iter()
            .find(|r| time >= r.from - 1e-6 && time < r.to - SEAM)
        {
            return rest.to;
        }
        let beats = self.beats();
        let base = beats.index(time, false) as f64;
        let mut end = beats.at((base + count) as i64);
        if end < time + MIN_SHOT {
            end = beats.at((base + count + 1.0) as i64);
        }
        self.settle(time, end, self.section_beats(time).unwrap_or([2.0, 4.0])[0])
    }

    fn seam_plan(&mut self, time: f64) -> (f64, f64) {
        if self.in_burst(time) {
            let end = self
                .next_seam(time)
                .unwrap_or_else(|| self.burst.as_ref().map_or(f64::NAN, |b| b.to));
            return (end, end);
        }
        let [low, high] = self.section_beats(time).unwrap_or([2.0, 4.0]);
        let count = low + (self.rng.roll() * (high - low + 1.0)).floor();
        (self.seam_cut(time, count), self.seam_cut(time, high * 2.0))
    }

    fn fit_room(&self, time: f64, end: f64, room: f64) -> (f64, Option<f64>) {
        if end - time <= room + 1e-6 {
            return (end, None);
        }
        let beats = self.beats();
        let mut index = beats.index(time + room, false);
        while beats.at(index) >= time + MIN_SHOT - 1e-6 {
            let at = beats.at(index);
            if at <= time + room + 1e-6 && at < end - 1e-6 && self.safe_cut(at) {
                return (at, None);
            }
            index -= 1;
        }
        let own = ((time + room) * 1000.0).floor() / 1000.0;
        if own >= time + MIN_SHOT && self.safe_cut(own) {
            return (own, None);
        }
        (end, Some(round(time + jmax(0.0, room))))
    }

    fn measured_in(&self, index: usize, field: &str) -> Vec<f64> {
        let shot = &self.shots[index];
        samples_in(
            self.clip(&shot.clip),
            shot.in_,
            shot.in_ + (shot.end - shot.start),
        )
        .iter()
        .map(|s| s.field(field))
        .filter(|v| v.is_finite())
        .collect()
    }

    fn flash_peak(&self, index: usize, most: f64) -> f64 {
        let list = self.measured_in(index, "luma");
        if list.is_empty() {
            most
        } else {
            round(jmin(
                most,
                0.3 + sum(list.iter().copied()) / list.len() as f64,
            ))
        }
    }
}

impl Pace {
    fn line_name(&self) -> &'static str {
        if self.beats == 1.0 {
            "velocity"
        } else {
            "promo"
        }
    }
}

fn by_score(list: &mut [M]) {
    list.sort_by(|a, b| order(b.score - a.score));
}

fn text_field(input: &Value, key: &str) -> Option<String> {
    input
        .get(key)
        .filter(|v| !v.is_null())
        .map(|v| text_of(Some(v)))
}

/// `planEdit(input)`: the whole plan as JSON, or the error the original throws.
pub fn plan_edit(input: &Value) -> Result<Value, String> {
    plan_edit_with_card_lines(input).map(|(plan, _)| plan)
}

/// [`plan_edit`] and `cardLines(plan.cards)`, the receipt's lines for the deck's cards (printed
/// from the plan's own key order, as the original's `JSON.stringify` prints them).
pub fn plan_edit_with_card_lines(input: &Value) -> Result<(Value, Vec<String>), String> {
    let empty = Vec::new();
    let mut clips: Vec<Clip> = input
        .get("clips")
        .and_then(Value::as_array)
        .unwrap_or(&empty)
        .iter()
        .map(Clip::read)
        .collect();
    let music = input.get("music").filter(|m| !m.is_null());
    let voice = input.get("voice").filter(|v| truthy(Some(v)));
    let frame_value = input.get("frame").cloned().unwrap_or(Value::Null);
    let frame = (
        num(&frame_value, "width").unwrap_or(f64::NAN),
        num(&frame_value, "height").unwrap_or(f64::NAN),
    );
    let treatment = input.get("treatment").and_then(Value::as_str).unwrap_or("");
    let deck = input.get("deck").filter(|d| !d.is_null());
    let seed = match input.get("seed") {
        None => 1.0,
        Some(Value::Null) => 0.0,
        Some(value) => value.as_f64().unwrap_or(f64::NAN),
    };
    let pace_name = input
        .get("pace")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty());
    let pace = match pace_name {
        Some(name) => Some(pace_named(name).ok_or_else(|| format!("unknown pace {name}"))?),
        None => None,
    };
    let accents = truthy(input.get("accents"));
    let paced = pace.is_some();
    let rng = Seeded::new(seed * 31.0 + 7.0);
    let style = edit_style_with_grammar(treatment, deck, seed, Some(input))
        .ok_or_else(|| format!("unknown treatment {treatment}"))?;
    let mut by_key = HashMap::new();
    for (index, clip) in clips.iter().enumerate() {
        by_key.insert(clip.key.clone(), index);
    }
    for clip in &mut clips {
        if clip.kind != "picture" {
            clip.kind = if is_screen_recording(clip) {
                "screen"
            } else {
                "camera"
            }
            .into();
        }
    }
    let lines_value = input.get("lines");
    let lines_off = lines_value == Some(&Value::Bool(false));
    let ranked = rank_moments(&clips, voice.is_some() || lines_off);
    let mut moments: Vec<M> = ranked.clone();
    let strong: Vec<M> = moments
        .iter()
        .filter(|m| m.score >= KEEP_BAR)
        .cloned()
        .collect();
    if strong.iter().filter(|m| m.kind == "visual").count() >= 3
        || strong.iter().any(|m| m.kind == "speech")
    {
        moments = strong;
    }
    let grid: Option<Grid> = music.and_then(|m| beat_grid(m.get("analysis")));
    let beat = grid.map_or(FREE_BEAT, |g| g.period);

    // ---- the hook and the length ----
    let Some(opening) = opening_moment(&moments).or_else(|| moments.first().cloned()) else {
        return Err(NO_MOMENT.into());
    };
    let speech_all: Vec<M> = moments
        .iter()
        .filter(|m| {
            m.kind == "speech"
                && m.id != opening.id
                && m.score >= SPEECH_BAR
                && m.words.as_ref().map_or(0, Vec::len) >= 3
        })
        .cloned()
        .collect();
    let open_length = if opening.kind == "speech" {
        opening.out - opening.in_
    } else {
        jmin(opening.out - opening.in_, jmax(2.0, 4.0 * beat))
    };
    let title_kind: &'static str = if style.title == "push-through-type" {
        "push-through-type"
    } else {
        "headline"
    };
    let base_title_length = title_length_of(title_kind);
    let end_room = num(input, "endRoom");
    let mut duration = num(input, "duration")
        .filter(|d| *d != 0.0 && !d.is_nan())
        .unwrap_or(f64::NAN);
    if duration.is_nan() {
        if let Some(voice) = voice {
            duration = 0.4
                + num(voice, "duration").unwrap_or(f64::NAN)
                + 0.8
                + end_card_space(end_room, f64::INFINITY);
        } else {
            let speech = sum(speech_all.iter().map(|m| m.out - m.in_))
                + if opening.kind == "speech" {
                    open_length
                } else {
                    0.0
                };
            let footage = sum(clips.iter().map(|c| c.end() - c.in_.unwrap_or(0.0)));
            let pictures = jmin(30.0, footage * 0.12);
            duration = jmin(
                45.0,
                max_of([
                    if speech > 0.0 { 15.0 } else { 12.0 },
                    speech / SPEECH_SHARE * 0.8,
                    pictures,
                ]),
            );
        }
    }
    let duration = round(jmax(6.0, jmin(600.0, duration)));
    let end_space = end_card_space(end_room, duration);

    // ---- the music ----
    let mut music_plan: Option<Vec<(&str, J)>> = None;
    let mut music_drop: Option<f64> = None;
    let mut music_rise: Option<f64> = None;
    let mut music_offset = 0.0;
    let mut beats: Option<EditBeats> = None;
    let curve: Vec<f64> = music
        .and_then(|m| m.get("curve"))
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .map(|v| v.as_f64().unwrap_or(f64::NAN))
                .collect()
        })
        .unwrap_or_default();
    if let Some(music) = music {
        let music_duration = num(music, "duration").unwrap_or(f64::NAN);
        let body_at = open_length + base_title_length;
        let mut measured = drop_time(&curve, 4.0, f64::INFINITY);
        if let Some((at, rise)) = measured {
            let shape_drop = music
                .get("shape")
                .and_then(|s| s.get("sections"))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find(|part| {
                    part.get("kind").and_then(Value::as_str) == Some("drop")
                        && num(part, "at").is_some_and(|a| a.is_finite() && (a - at).abs() <= 1.5)
                })
                .and_then(|part| num(part, "at"));
            if let Some(drop_at) = shape_drop {
                measured = Some((drop_at, rise));
            }
        }
        let drop = measured.map(|(at, _)| at);
        let mut offset;
        if let Some(grid) = grid.filter(|_| {
            drop.is_some_and(|d| {
                d - body_at >= 0.0 && d - body_at + duration <= music_duration - 0.5
            })
        }) {
            let landing = bar_at_or_after(&grid, drop.unwrap_or(f64::NAN) - beat * 1.5);
            offset = landing - body_at;
        } else {
            let start = loudest_start(&curve, jmin(duration, music_duration));
            offset = match &grid {
                Some(grid) => bar_at_or_after(grid, jmax(0.0, start)),
                None => start,
            };
            if offset + duration > music_duration {
                offset = jmax(0.0, music_duration - duration);
            }
        }
        let offset = round(jmax(0.0, offset));
        beats = grid.map(|g| EditBeats::new(g, offset, 0.0));
        music_offset = offset;
        music_drop = drop.map(|d| round(d - offset));
        music_rise = measured.map(|(_, rise)| rise);
        let mut plan: Vec<(&str, J)> = Vec::new();
        if let Some(src) = music.get("src") {
            plan.push(("src", J::from(src)));
        }
        plan.push(("duration", J::Num(music_duration)));
        plan.push(("offset", J::Num(offset)));
        plan.push(("start", J::Num(0.0)));
        plan.push(("bpm", J::from(grid.map(|g| g.bpm))));
        plan.push(("drop", J::from(music_drop)));
        plan.push(("rise", J::from(music_rise)));
        music_plan = Some(plan);
    }
    let song_scale = pace.map_or(style.beats[0], |p| p.beats) / 2.0;
    let song: Option<Song> = match (
        music
            .and_then(|m| m.get("shape"))
            .filter(|s| truthy(Some(s))),
        &beats,
    ) {
        (Some(shape), Some(_)) => song_sections(shape, music_offset, &curve, duration, song_scale),
        _ => None,
    };
    let song_hits: Vec<Hit> = if song.is_some() {
        let mut hits: Vec<Hit> = music
            .and_then(|m| m.get("analysis"))
            .and_then(|a| a.get("onsets"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|onset| {
                num(onset, "time").is_some_and(f64::is_finite)
                    && num(onset, "strength").unwrap_or(0.0) >= HIT
            })
            .map(|onset| Hit {
                at: round(num(onset, "time").unwrap_or(f64::NAN) - music_offset),
                strength: num(onset, "strength"),
            })
            .filter(|hit| hit.at > 0.0 && hit.at < duration)
            .collect();
        hits.sort_by(|a, b| order(a.at - b.at));
        hits
    } else {
        Vec::new()
    };
    if beats.is_none() && (paced || accents) {
        beats = Some(EditBeats::new(
            Grid {
                first: 0.0,
                period: FREE_BEAT,
                bpm: f64::NAN,
                bar: 0,
            },
            0.0,
            0.0,
        ));
    }
    let mut p = Planner {
        clips,
        by_key,
        voice: voice.is_some(),
        pace,
        paced,
        rng,
        style,
        beat,
        beats,
        song,
        locks: Vec::new(),
        burst: None,
        burst_moments: HashSet::new(),
        shots: Vec::new(),
        used: HashSet::new(),
        t: 0.0,
        body_end: 0.0,
        last_index: 0,
        run_from: None,
        phrases: None,
        pools: Vec::new(),
        turn: 0,
    };
    p.locks = p
        .song
        .as_ref()
        .map(|s| {
            s.seams
                .iter()
                .map(|seam| (seam.at, seam.kind.clone()))
                .collect()
        })
        .unwrap_or_default();
    let drop_cut = |p: &Planner, time: f64| {
        if p.song.is_some() {
            round(time)
        } else {
            p.beats().nearest(time)
        }
    };

    // ---- the shots ----
    let first_cut = p.on_beat(open_length, 0.0);
    p.add_shot(
        Rc::clone(&opening),
        0.0,
        jmax(first_cut, open_length),
        "hook",
        None,
    );
    p.t = p.shots[0].end;
    let title_at = p.t;
    let mut title_length = base_title_length;
    if let Some(drop) = music_drop
        && p.beats.is_some()
    {
        let landing = drop_cut(&p, drop);
        if landing - title_at >= 1.8 && landing - title_at <= 3.4 {
            title_length = round(landing - title_at);
        }
    }
    p.body_end = round(duration - end_space);
    if paced {
        let beats = *p.beats();
        let mut last = beats.index(p.body_end, false);
        if beats.at(last) > p.body_end + 1e-6 {
            last -= 1;
        }
        p.last_index = last;
        p.body_end = beats.at(last);
    }
    let body_end = p.body_end;

    // The burst.
    let luma_of = |p: &Planner, moment: &Moment| -> Option<f64> {
        let list: Vec<f64> = samples_in(p.clip(&moment.clip), moment.in_ - 0.25, moment.in_ + 0.25)
            .iter()
            .map(|s| s.luma)
            .filter(|v| v.is_finite())
            .collect();
        (!list.is_empty()).then(|| sum(list.iter().copied()) / list.len() as f64)
    };
    let mut burst_locks: Vec<f64> = Vec::new();
    let passages: Vec<Passage> = match p
        .song
        .as_ref()
        .filter(|_| !song_hits.is_empty() && song_scale <= 1.0)
    {
        Some(song) => {
            let beats = *p.beats();
            let mut beat_times = Vec::new();
            let mut index = beats.index(0.0, true);
            while beats.at(index) <= body_end + 1e-6 {
                beat_times.push(beats.at(index));
                index += 1;
            }
            let clear = title_at + title_length + jmax(beat, 0.8) + beat + MIN_SHOT;
            burst_passages(
                &song_hits.iter().map(|h| h.at).collect::<Vec<_>>(),
                &beat_times,
                song,
            )
            .into_iter()
            .filter(|e| e.from >= clear && e.to <= body_end - MIN_SHOT)
            .collect()
        }
        None => Vec::new(),
    };
    {
        if !passages.is_empty() {
            let chosen = passages
                [(Seeded::new(seed * 53.0 + 11.0).roll() * passages.len() as f64).floor() as usize]
                .clone();
            let mut times = vec![chosen.from];
            times.extend(chosen.cuts.iter().copied());
            times.push(chosen.to);
            let longest = max_of(times.windows(2).map(|w| w[1] - w[0]));
            let mut lit: Vec<(M, f64)> = moments
                .iter()
                .filter(|m| {
                    m.kind == "visual" && m.id != opening.id && p.room_of(m) >= longest - 1e-6
                })
                .filter_map(|m| luma_of(&p, m).map(|luma| (Rc::clone(m), luma)))
                .collect();
            lit.sort_by(|a, b| order(a.1 - b.1));
            let mut band: Vec<(M, f64)> = Vec::new();
            let mut high = 0;
            for low in 0..lit.len() {
                high = high.max(low);
                while high + 1 < lit.len() && lit[high + 1].1 - lit[low].1 <= BURST_LUMA + 1e-9 {
                    high += 1;
                }
                if high - low + 1 > band.len() {
                    band = lit[low..=high].to_vec();
                }
            }
            if band.len() >= times.len() - 1 {
                band.sort_by(|a, b| order(b.0.score - a.0.score));
                for (moment, _) in band.iter().take(times.len() - 1) {
                    p.burst_moments.insert(moment.id);
                }
                burst_locks = times;
                p.burst = Some(chosen);
            }
        }
    }
    if !burst_locks.is_empty() {
        let mut locks: Vec<(f64, String)> = p.locks.clone();
        locks.extend(burst_locks.iter().map(|at| (*at, "burst".to_string())));
        locks.sort_by(|a, b| order(a.0 - b.0));
        p.locks = locks;
    }

    // 2. The body.
    let budget = (body_end - title_at) * SPEECH_SHARE;
    let line_candidates: Vec<M> = if voice.is_some() {
        Vec::new()
    } else {
        ranked
            .iter()
            .filter(|m| m.kind == "speech" && m.id != opening.id)
            .cloned()
            .collect()
    };
    let all_speech: Vec<M> = ranked
        .iter()
        .filter(|m| m.kind == "speech")
        .cloned()
        .collect();
    let lines_option = match lines_value {
        Some(Value::Bool(false)) => LinesOption::Off,
        Some(Value::Array(list)) => {
            LinesOption::List(list.iter().map(|v| text_of(Some(v))).collect())
        }
        Some(Value::Number(count)) => LinesOption::Count(count.as_f64().unwrap_or(f64::NAN)),
        _ => LinesOption::Default,
    };
    let message = input
        .get("message")
        .filter(|m| !m.is_null())
        .map(|m| text_of(Some(m)))
        .unwrap_or_default();
    let line_pick = pick_lines(
        &line_candidates,
        &lines_option,
        duration,
        opening.kind == "speech",
        budget,
        &all_speech,
        &message,
        speech_all.len(),
    );
    let mut speech_chosen: Vec<M> = line_pick
        .chosen
        .iter()
        .map(|e| Rc::clone(&e.moment))
        .collect();
    let clip_order = |m: &Moment| {
        let index = p
            .clips
            .iter()
            .position(|c| c.key == m.clip)
            .map_or(-1.0, |i| i as f64);
        index * 1e6 + m.in_
    };
    speech_chosen.sort_by(|a, b| order(clip_order(a) - clip_order(b)));
    p.pools = p
        .clips
        .iter()
        .map(|clip| {
            let mut pool: Vec<M> = moments
                .iter()
                .filter(|m| m.kind == "visual" && m.clip == clip.key && m.id != opening.id)
                .cloned()
                .collect();
            by_score(&mut pool);
            pool
        })
        .collect();
    p.turn = (p.rng.roll() * p.pools.len().max(1) as f64).floor() as usize;
    let hero = pace.map_or(f64::NAN, |pc| pc.hero);
    let mut last_speech = true;
    let mut queue: VecDeque<M> = speech_chosen.into_iter().collect();
    let song_on = p.song.is_some();
    while p.t < body_end - if paced || song_on { 0.05 } else { 0.6 } {
        let t = p.t;
        let mut planned: Option<(f64, f64)> = None;
        let first = t == title_at;
        let unused_pictures = p
            .pools
            .iter()
            .any(|pool| pool.iter().any(|m| !p.used.contains(&m.id)));
        let mut moment: Option<M>;
        if !queue.is_empty() && !first && !p.in_burst(t) && (!last_speech || !unused_pictures) {
            moment = queue.pop_front();
        } else if first {
            let need = title_length + jmax(beat, 0.8);
            let mut fits: Vec<M> = moments
                .iter()
                .filter(|m| {
                    m.kind == "visual"
                        && !p.used.contains(&m.id)
                        && !p.burst_moments.contains(&m.id)
                        && p.room_of(m) >= need
                })
                .cloned()
                .collect();
            by_score(&mut fits);
            moment = match fits.into_iter().next() {
                Some(m) => Some(m),
                None => p.next_picture(0.0),
            };
        } else {
            let need = if song_on {
                let plan = p.seam_plan(t);
                planned = Some(plan);
                plan.0 - t
            } else if paced {
                p.planned_end(t) - t
            } else {
                0.0
            };
            moment = p.next_picture(need).or_else(|| queue.pop_front());
        }
        if first && let Some(m) = moment.clone().filter(|m| m.kind == "visual") {
            let mut end = p.on_beat(t + title_length + jmax(beat, 0.8), 0.0);
            if paced && end - t > hero + 1e-6 {
                let beats = *p.beats();
                let index = p.beat_of(t + hero);
                end = beats.at(index
                    - if beats.at(index) > t + hero + 1e-6 {
                        1
                    } else {
                        0
                    });
            }
            let seam = p
                .song
                .as_ref()
                .and_then(|s| {
                    s.seams
                        .iter()
                        .find(|e| e.at >= t + title_length - SEAM && e.at <= end + beat)
                })
                .map(|s| s.at);
            if let Some(seam) = seam {
                end = seam;
            } else if song_on {
                end = p.settle(t, end, 1.0);
            }
            let fit = if song_on {
                p.fit_room(t, jmin(end, body_end), p.room_of(&m))
            } else {
                (end, None)
            };
            p.add_shot(m, t, jmin(fit.0, body_end), "body", fit.1);
            p.t = p.shots.last().map_or(t, |s| s.end);
            last_speech = false;
            continue;
        }
        if moment.is_none() {
            let mut spare: Vec<M> = ranked
                .iter()
                .filter(|m| {
                    m.kind == "visual"
                        && !p.used.contains(&m.id)
                        && p.allowed(m)
                        && p.room_of(m) >= 0.8
                })
                .cloned()
                .collect();
            by_score(&mut spare);
            moment = spare.into_iter().next();
            if moment.is_none() {
                let source = if moments.iter().any(|m| m.kind == "visual") {
                    &moments
                } else {
                    &ranked
                };
                let mut pictures: Vec<M> = source
                    .iter()
                    .filter(|m| m.kind == "visual")
                    .cloned()
                    .collect();
                by_score(&mut pictures);
                let again = pictures.get(p.shots.len() % pictures.len().max(1)).cloned();
                moment = match again {
                    Some(again) => {
                        let end = p.clip(&again.clip).end();
                        Some(Rc::new(Moment {
                            in_: round(jmin(end - 1.0, again.in_ + 0.5)),
                            ..again.copy()
                        }))
                    }
                    None => queue.pop_front(),
                };
                if moment.is_none() {
                    break;
                }
            }
        }
        let moment = moment.expect("moment");
        let speech = moment.kind == "speech" && voice.is_none();
        if song_on && !speech {
            let plan = match planned {
                Some(plan) => plan,
                None => p.seam_plan(t),
            };
            let room = p.room_of(&moment);
            let hold = moment.motion.unwrap_or(0.0) >= HOLD_MOTION
                && plan.1 > plan.0
                && plan.1 - t <= room + 1e-6
                && p.rng.roll() < 0.5;
            let fit = p.fit_room(t, jmin(if hold { plan.1 } else { plan.0 }, body_end), room);
            if fit.0 <= t + 0.05 {
                break;
            }
            p.add_shot(moment, t, fit.0, "body", fit.1);
            p.t = p.shots.last().map_or(t, |s| s.end);
            last_speech = false;
            continue;
        }
        if paced && !speech {
            let mut end = p.planned_end(t);
            let room = p.room_of(&moment);
            if end - t > room + 1e-6 {
                let steps = jmax(1.0, ((room + 1e-6) / beat).floor());
                end = p.beats().at((p.beat_of(t) as f64 + steps) as i64);
            }
            if end <= t + 0.05 {
                break;
            }
            p.add_shot(moment, t, jmin(end, body_end), "body", None);
            p.t = p.shots.last().map_or(t, |s| s.end);
            last_speech = false;
            continue;
        }
        let natural = if speech {
            moment.out - moment.in_
        } else {
            let length = p.picture_length(&moment);
            jmin(moment.out - moment.in_, length)
        };
        let mut end = p.on_beat(t + natural, 0.0);
        if end - t < 0.8 {
            end = p.on_beat(t + 0.8, 0.0);
        }
        if !paced && end > body_end - 0.6 {
            end = body_end;
        }
        if !paced && body_end - end < 1.2 {
            end = body_end;
        }
        if end > body_end {
            end = body_end;
        }
        if end <= t + 0.3 {
            break;
        }
        p.add_shot(moment, t, end, "body", None);
        p.t = p.shots.last().map_or(t, |s| s.end);
        last_speech = speech;
    }
    // The end card's shot.
    let mut fresh: Vec<M> = moments
        .iter()
        .filter(|m| {
            m.kind == "visual" && !p.used.contains(&m.id) && p.clip(&m.clip).kind == "camera"
        })
        .cloned()
        .collect();
    by_score(&mut fresh);
    let mut pictures: Vec<M> = moments
        .iter()
        .filter(|m| m.kind == "visual")
        .cloned()
        .collect();
    by_score(&mut pictures);
    let end_moment = fresh
        .into_iter()
        .next()
        .or_else(|| pictures.into_iter().next())
        .unwrap_or_else(|| Rc::clone(&opening));
    let last_index = p.shots.len() - 1;
    if p.shots[last_index].end > body_end - 0.05 || paced {
        let room = p.room_of(&p.shots[last_index].moment);
        let stretched = &mut p.shots[last_index];
        if song_on && stretched.freeze_at.is_none() && body_end - stretched.start > room + 1e-6 {
            stretched.freeze_at = Some(round(stretched.start + room));
        }
        stretched.end = body_end;
    }
    let end_copy = Rc::new(Moment {
        kind: "visual".into(),
        until: None,
        ..end_moment.copy()
    });
    p.add_shot(end_copy, body_end, duration, "end", None);
    {
        let last = p.shots.last_mut().expect("end shot");
        if last.end < duration - 1e-6 {
            last.freeze_at = Some(last.end);
            last.end = duration;
        }
    }

    // ---- cuts on footage impacts ----
    let mut snaps: Vec<[f64; 4]> = Vec::new();
    let motion_at = |clip: &Clip, time: f64| -> Option<Value> {
        clip.events
            .iter()
            .find(|e| {
                e.get("kind").and_then(Value::as_str) == Some("motion")
                    && time >= num(e, "t").unwrap_or(f64::NAN) - 1e-6
                    && time <= num(e, "to").unwrap_or(f64::NAN) + 1e-6
            })
            .and_then(|e| e.get("dir").cloned())
            .filter(|dir| !dir.is_null())
    };
    if song_on && !song_hits.is_empty() {
        let count = p.shots.len();
        for index in 2..count.saturating_sub(1) {
            let (shot, next) = (&p.shots[index], &p.shots[index + 1]);
            if shot.role != "body"
                || next.role != "body"
                || shot.speech
                || next.speech
                || shot.freeze_at.is_some()
                || next.freeze_at.is_some()
            {
                continue;
            }
            let clip = p.clip(&shot.clip);
            let impacts: Vec<&Value> = clip
                .events
                .iter()
                .filter(|e| e.get("kind").and_then(Value::as_str) == Some("impact"))
                .collect();
            let cut = shot.end;
            if impacts.is_empty()
                || p.on_seam(cut)
                || p.rest_at(cut).is_some()
                || p.in_burst(cut)
                || p.in_burst(shot.start)
            {
                continue;
            }
            let after = p.next_seam(cut);
            let low = jmax(shot.start + MIN_SHOT, next.end - p.room_of(&next.moment));
            let high = jmin(
                jmin(
                    next.end - MIN_SHOT,
                    after.unwrap_or(f64::INFINITY) - MIN_SHOT,
                ),
                body_end - MIN_SHOT,
            );
            let until = if clip.kind == "screen" {
                f64::INFINITY
            } else {
                shot.moment.until.unwrap_or(f64::INFINITY)
            };
            let room_end = jmin(clip.end(), until);
            let next_clip = p.clip(&next.clip);
            let incoming = motion_at(next_clip, next.in_).filter(|d| truthy(Some(d)));
            let clip_frame = if clip.rate > 0.0 {
                1.0 / clip.rate
            } else {
                FRAME
            };
            let start = shot.start;
            let carry = |new_in: f64, at: f64| -> f64 {
                match &incoming {
                    Some(dir)
                        if motion_at(clip, new_in + (at - start) - clip_frame).as_ref()
                            == Some(dir) =>
                    {
                        1.0
                    }
                    _ => 0.0,
                }
            };
            let ask = SnapAsk {
                cut,
                start,
                in_: shot.in_,
                room_end,
                impacts: &impacts,
                hits: &song_hits,
                low,
                high,
                reach: jmin(0.75 * beat, 0.5),
                frame: FRAME,
                clip_frame,
                hold: frames_per_drawing(clip).unwrap_or(1.0),
            };
            let Some(snap) = snap_to_impact(&ask, carry) else {
                continue;
            };
            if p.rest_at(snap.at).is_some() {
                continue;
            }
            let n = p.shots[index].n;
            let shot = &mut p.shots[index];
            shot.in_ = snap.in_;
            shot.end = snap.at;
            shot.impact = Some([snap.hit, snap.impact, snap.early]);
            p.shots[index + 1].start = snap.at;
            snaps.push([n as f64, snap.at, snap.hit, snap.early]);
        }
    }

    // ---- layouts, camera, transitions ----
    let frame_shape = shape_of(frame.0, frame.1);
    let camera_clips: Vec<usize> = p
        .clips
        .iter()
        .enumerate()
        .filter(|(_, c)| c.kind == "camera" && shape_of(c.width, c.height) == frame_shape)
        .map(|(i, _)| i)
        .collect();
    let mut side: u8 = if p.rng.roll() < 0.5 { 0 } else { 1 };
    for index in 0..p.shots.len() {
        let shot = &p.shots[index];
        let clip = p.clip(&shot.clip);
        let stretch = (shot.in_, shot.in_ + (shot.end - shot.start));
        let marked = marked_subject(clip, stretch.0, stretch.1);
        let detected = if marked.is_none() {
            Some(subjects_in(&clip.subject_samples, stretch.0, stretch.1))
        } else {
            None
        };
        let focus = marked
            .map(|m| m.center)
            .or_else(|| face_center(clip, stretch.0, stretch.1))
            .or_else(|| detected.and_then(|d| d.0));
        let mut partner: Option<(usize, f64, Option<[f64; 2]>)> = None;
        if clip.kind == "screen" && !camera_clips.is_empty() {
            let which = ((shot.n as f64 + seed) % camera_clips.len() as f64) as usize;
            let partner_clip = &p.clips[camera_clips[which]];
            let found = moments
                .iter()
                .find(|m| {
                    m.clip == partner_clip.key && m.kind == "visual" && !p.used.contains(&m.id)
                })
                .cloned();
            let partner_in = match &found {
                Some(m) => m.in_,
                None => jmin(partner_clip.duration - (shot.end - shot.start), 1.0),
            };
            if let Some(m) = &found {
                p.used.insert(m.id);
            }
            let partner_clip = &p.clips[camera_clips[which]];
            partner = Some((
                camera_clips[which],
                round(jmax(0.0, partner_in)),
                face_center(partner_clip, partner_in, partner_in + 2.0),
            ));
        }
        let shot = &p.shots[index];
        let clip = p.clip(&shot.clip);
        let partner_view = partner.map(|(i, _, focus)| Partner {
            width: p.clips[i].width,
            height: p.clips[i].height,
            focus,
        });
        let mut layout = shot_layout(
            clip,
            frame,
            focus,
            marked.map(|m| m.bx),
            if focus.is_some() {
                None
            } else {
                detected.and_then(|d| d.1)
            },
            partner_view.as_ref(),
            side,
            1.0,
            shot.speech || voice.is_some(),
        );
        if let Some((i, partner_in, _)) = partner {
            let mut entry = layout
                .json
                .get("partner")
                .cloned()
                .unwrap_or(J::Obj(Vec::new()));
            entry.set("clip", J::from(p.clips[i].key.as_str()));
            entry.set("in", J::Num(partner_in));
            layout.json.set("partner", entry);
        }
        if layout.kind != "fill" {
            side = 1 - side;
        }
        let shot = &mut p.shots[index];
        shot.layout = Some(layout);
        shot.focus = focus;
    }
    let sideways = |p: &Planner, index: usize| -> Option<f64> {
        let list = p.measured_in(index, "dx");
        if list.is_empty() {
            return None;
        }
        let dx = sum(list.iter().copied()) / list.len() as f64;
        (dx.abs() >= 0.02).then(|| dx.signum())
    };
    let real_drop =
        p.beats.is_some() && music_drop.is_some() && music_rise.is_some_and(|r| r >= DROP_HIT_RISE);
    let landing = if real_drop {
        music_drop.map(|d| drop_cut(&p, d))
    } else {
        None
    };
    let drop_size = if real_drop {
        jmin(1.0, (music_rise.unwrap_or(f64::NAN) - DROP_HIT_RISE) / 6.0)
    } else {
        0.0
    };
    let on_drop = |time: f64| landing.is_some_and(|l| (time - l).abs() <= SEAM);
    let kinds = p.style.transitions.clone();
    let mut previous: Option<String> = None;
    for index in 1..p.shots.len() {
        if index == 1 {
            let at = p.shots[1].start;
            p.shots[1].transition = Some(Transition {
                kind: if title_kind == "push-through-type" {
                    "title"
                } else {
                    "cut"
                }
                .into(),
                at,
                length: None,
                mv: None,
                direction: None,
                peak: None,
            });
            continue;
        }
        let mut kind = "cut".to_string();
        if p.rng.roll() < p.style.density && p.shots[index].role != "end" {
            let weights: Vec<(String, f64)> = kinds
                .iter()
                .enumerate()
                .map(|(place, name)| {
                    let base = if previous.as_deref() == Some(name.as_str()) {
                        0.2
                    } else {
                        1.0
                    };
                    let rank = match place {
                        0 => 3.0,
                        1 => 2.0,
                        _ => 1.0,
                    };
                    (name.clone(), base * rank)
                })
                .collect();
            let total = sum(weights.iter().map(|w| w.1));
            let mut point = p.rng.roll() * total;
            kind = weights
                .iter()
                .find(|(_, weight)| {
                    point -= weight;
                    point <= 0.0
                })
                .map_or_else(|| kinds[0].clone(), |(name, _)| name.clone());
        }
        let start = p.shots[index].start;
        if LOUD_TRANSITIONS.contains(&kind.as_str()) && !on_drop(start) {
            kind = "cut".into();
        }
        if song_on && kind != "cut" && !LOUD_TRANSITIONS.contains(&kind.as_str()) {
            let smooth = p.section_smooth(start).unwrap_or(false);
            if smooth && !SOFT_TRANSITIONS.contains(&kind.as_str()) {
                kind = "dissolve".into();
            } else if !smooth && (SOFT_TRANSITIONS.contains(&kind.as_str()) || p.on_seam(start)) {
                kind = "cut".into();
            }
        }
        if (p.shots[index].loose() || p.shots[index - 1].loose())
            && (move_transition(&kind).is_some() || kind == "push-transition")
        {
            kind = "dissolve".into();
        }
        let in_burst_cut = p
            .burst
            .as_ref()
            .is_some_and(|b| start >= b.from - SEAM && start <= b.to + SEAM);
        if p.shots[index - 1].impact.is_some() || in_burst_cut {
            kind = "cut".into();
        }
        let room = jmin(
            p.shots[index].end - p.shots[index].start,
            p.shots[index - 1].end - p.shots[index - 1].start,
        );
        if kind != "cut" && room < transition_length(&kind).unwrap_or(0.0) * 1.25 + 0.4 {
            kind = "cut".into();
        }
        let uses = p.shots[..index]
            .iter()
            .filter(|s| s.transition_kind() == Some(kind.as_str()))
            .count();
        let length = if kind == "cut" {
            0.0
        } else {
            round(transition_length(&kind).unwrap_or(0.0) * [1.0, 1.15, 0.88, 1.25, 0.94][uses % 5])
        };
        let mut transition = Transition {
            kind: kind.clone(),
            at: start,
            length: Some(length),
            mv: move_transition(&kind),
            direction: None,
            peak: None,
        };
        if kind == "push-transition" {
            transition.direction = Some(sideways(&p, index).unwrap_or(-1.0));
        }
        if kind == "flash" {
            transition.peak = Some(p.flash_peak(index - 1, round(0.5 + 0.4 * drop_size)));
        }
        p.shots[index].transition = Some(transition);
        if kind != "cut" {
            previous = Some(kind);
        }
    }
    let camera_count = p.style.camera.len();
    let camera_turn = (p.rng.roll() * camera_count as f64).floor() as usize;
    for index in 0..p.shots.len() {
        let moving = p.shots[index].moment.motion.unwrap_or(0.0) > 0.3;
        let mut kind = p.style.camera[(camera_turn + index) % camera_count].clone();
        if kind == "parallax" && p.shots[index].layout_kind() == "fill" {
            kind = "drift".into();
        }
        let direction = if p.rng.roll() < 0.5 { -1.0 } else { 1.0 };
        let screen = p.clip(&p.shots[index].clip).kind == "screen";
        p.shots[index].camera = Some(Camera {
            kind,
            amount: if moving || screen { 0.03 } else { 0.06 },
            direction,
        });
    }

    // ---- speed: only from the deck ----
    if p.style.speed_ramp {
        let candidate = p.shots.iter().position(|s| {
            !s.speech
                && s.role == "body"
                && s.end - s.start >= 2.0
                && s.moment.motion.unwrap_or(0.0) > 0.05
                && s.layout_kind() == "fill"
        });
        if let Some(index) = candidate {
            let blend = frames_per_drawing(p.clip(&p.shots[index].clip)) == Some(1.0);
            let shot = &mut p.shots[index];
            let mut ramp = J::obj([
                (
                    "at",
                    J::Num(round(shot.start + (shot.end - shot.start) * 0.5)),
                ),
                ("to", J::Num(0.5)),
            ]);
            if blend {
                ramp.set("blend", J::Bool(true));
            }
            shot.ramp = Some(ramp);
        }
    }
    if p.style.freeze && p.shots[0].moment.kind != "speech" {
        p.shots[0].freeze_at = Some(round(jmax(0.5, p.shots[0].end - 0.5)));
    }

    // ---- a hit on the song's drop only ----
    let mut hits: Vec<J> = Vec::new();
    let drop_shot = landing.and_then(|l| {
        p.shots
            .iter()
            .position(|s| s.role == "body" && !s.speech && l >= s.start - SEAM && l <= s.end - 0.5)
    });
    let drop_at = drop_shot.map(|i| round(jmax(p.shots[i].start, landing.unwrap_or(f64::NAN))));
    let drop_marked = drop_shot.is_some_and(|i| {
        on_drop(p.shots[i].start)
            && p.shots[i]
                .transition_kind()
                .is_some_and(|k| LOUD_TRANSITIONS.contains(&k))
    });
    let hit_of = |p: &Planner, kind: &str| -> J {
        let index = drop_shot.unwrap_or(0);
        let mut out = J::obj([
            ("at", J::from(drop_at)),
            ("shot", J::from(p.shots[index].n)),
            ("kind", J::from(kind)),
        ]);
        if kind == "flash" {
            out.set(
                "peak",
                J::Num(p.flash_peak(index, round(0.5 + 0.35 * drop_size))),
            );
        } else {
            out.set("strength", J::Num(round(0.25 + 0.2 * drop_size)));
        }
        out
    };
    if !p.style.hits.is_empty() && drop_shot.is_some() && !drop_marked {
        let first = p.style.hits[0].clone();
        hits.push(hit_of(&p, &first));
    }

    // ---- words on screen ----
    let mut captions: Vec<J> = Vec::new();
    let mut quiet: Vec<(f64, f64)> = Vec::new();
    for shot in &p.shots {
        if !shot.speech {
            continue;
        }
        let until = round(shot.end - 0.05);
        let words: Vec<(String, f64, f64)> = shot
            .moment
            .words
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .filter(|w| w.start >= shot.in_ - 0.05 && w.end <= shot.moment.out + 0.05)
            .map(|w| {
                (
                    w.text.clone(),
                    round(shot.start + w.start - shot.in_),
                    round(shot.start + w.end - shot.in_),
                )
            })
            .filter(|w| w.1 < until)
            .map(|(text, at, end)| {
                if end > at {
                    (text, at, end)
                } else {
                    (text, at, round(at + 0.04))
                }
            })
            .collect();
        if !words.is_empty() {
            quiet.extend(words.iter().map(|w| (w.1, w.2)));
            captions.push(J::obj([
                ("shot", J::from(shot.n)),
                ("energy", J::from(p.style.captions.as_str())),
                (
                    "words",
                    J::Arr(
                        words
                            .into_iter()
                            .map(|(text, at, end)| {
                                J::obj([
                                    ("text", J::from(text)),
                                    ("at", J::Num(at)),
                                    ("end", J::Num(end)),
                                ])
                            })
                            .collect(),
                    ),
                ),
                ("until", J::Num(until)),
            ]));
        }
    }
    let mut voice_plan = J::Null;
    if let Some(voice) = voice {
        let voice_duration = num(voice, "duration").unwrap_or(f64::NAN);
        let mut plan = J::Obj(Vec::new());
        if let Some(src) = voice.get("src") {
            plan.set("src", J::from(src));
        }
        plan.set("start", J::Num(0.4));
        plan.set("duration", J::Num(voice_duration));
        voice_plan = plan;
        let words: Vec<(J, f64, f64)> = voice
            .get("words")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|w| !truthy(w.get("unclear")))
            .map(|w| {
                let at = |key: &str| round(0.4 + num(w, key).unwrap_or(f64::NAN));
                (
                    w.get("text").map_or(J::Null, J::from),
                    at("start"),
                    at("end"),
                )
            })
            .filter(|w| w.2 <= duration - end_space + 0.5)
            .collect();
        if !words.is_empty() {
            quiet.extend(words.iter().map(|w| (w.1, w.2)));
            captions.push(J::obj([
                ("voice", J::Bool(true)),
                ("energy", J::from(p.style.captions.as_str())),
                (
                    "words",
                    J::Arr(
                        words
                            .into_iter()
                            .map(|(text, at, end)| {
                                J::obj([("text", text), ("at", J::Num(at)), ("end", J::Num(end))])
                            })
                            .collect(),
                    ),
                ),
            ]));
        }
    }
    let title_text = text_field(input, "title").filter(|t| !t.is_empty());
    let end_text = text_field(input, "end");
    let picked = ["rise", "lines", "fade-up", "rise"][(p.rng.roll() * 4.0).floor() as usize];
    let mut title = title_text.as_ref().map(|text| Title {
        kind: title_kind,
        text: text.clone(),
        at: round(title_at),
        dur: title_length,
        over: p.shots.get(1).map(|s| s.n),
        enter: if TITLE_ENTERS.contains(&p.style.title.as_str()) {
            p.style.title.clone()
        } else {
            picked.to_string()
        },
    });
    if let Some(title) = title.as_mut()
        && p.shots.get(1).is_none()
    {
        title.kind = "headline";
    }
    let end_card_at = round(body_end + 0.2);
    let end_card_text = text_field(input, "title").or_else(|| end_text.clone());
    let end_card_sub = if end_text.as_ref().is_some_and(|e| !e.is_empty()) && title_text.is_some() {
        end_text.clone()
    } else {
        None
    };

    // ---- accents on the downbeats ----
    let mut accent_count = 0;
    if accents && p.beats.is_some() {
        let beats = *p.beats();
        let mut downbeats = Vec::new();
        let mut index = beats.index(0.0, true);
        while beats.at(index) < body_end {
            if beats.is_downbeat(index) {
                downbeats.push(beats.at(index));
            }
            index += 1;
        }
        if let Some(title) = &title {
            quiet.push((title.at, title.at + title.dur));
        }
        for shot in &p.shots {
            if let Some(transition) = &shot.transition
                && transition.kind != "cut"
                && transition.kind != "title"
            {
                let length = transition.length.unwrap_or(f64::NAN);
                quiet.push((shot.start - length, shot.start + length));
            }
        }
        let ending = match (&p.phrases, p.run_from) {
            (Some(phrases), Some(run_from)) if phrases.len() > 1 => {
                beats.at(run_from + phrases.last().map_or(0, |ph| ph.from))
            }
            _ => round(body_end - (body_end - title_at) / 3.0),
        };
        for at in accent_times(&downbeats, title_at, body_end - 0.2, ending, &quiet) {
            let Some(index) = p
                .shots
                .iter()
                .position(|s| at >= s.start - 1e-6 && at < s.end - 0.15)
            else {
                continue;
            };
            if p.shots[index].loose() {
                continue;
            }
            let shot = &mut p.shots[index];
            shot.accents.get_or_insert_with(Vec::new).push(at);
            accent_count += 1;
            let fill = shot.layout_kind() == "fill";
            if let Some(camera) = shot.camera.as_mut()
                && fill
                && camera.kind != "drift"
            {
                camera.kind = "drift".into();
            }
        }
    }

    // ---- sound levels ----
    let heard: Vec<f64> = p
        .shots
        .iter()
        .filter(|s| s.speech)
        .filter_map(|s| p.clip(&s.clip).sound.flatten())
        .filter(|v| v.is_finite())
        .collect();
    let speech_target = voice.and_then(|v| num(v, "loud")).or_else(|| {
        if heard.is_empty() {
            None
        } else {
            Some(super::min_of(heard.iter().copied()))
        }
    });
    for index in 0..p.shots.len() {
        let sound = p.clip(&p.shots[index].clip).sound;
        if p.shots[index].speech
            && let Some(loud) = sound
        {
            let gain = gain_to(
                loud.or(speech_target).unwrap_or(0.0),
                speech_target.or(loud).unwrap_or(-20.0),
            );
            p.shots[index].volume = Some(whole(gain * 100.0) / 100.0);
        }
    }
    if let (Some(plan), Some(music)) = (music_plan.as_mut(), music) {
        let alone = speech_target.map_or(-18.0, |s| s - 3.0);
        let volume = whole(gain_to(num(music, "loud").unwrap_or(-14.0), alone) * 100.0) / 100.0;
        plan.push(("volume", J::Num(volume)));
        plan.push(("under", J::Num(whole(volume * 0.28 * 100.0) / 100.0)));
        plan.push(("end", J::Num(duration)));
    }

    // ---- the set piece from the deck ----
    let mut set_piece = J::Null;
    let mut set_piece_name: Option<&str> = None;
    match p.style.set_piece.as_deref() {
        Some("tile-ring") => {
            let host = p.shots.iter().rev().find(|s| {
                s.role == "body"
                    && !s.speech
                    && s.layout_kind() == "fill"
                    && s.end - s.start >= 2.4
                    && s.end <= body_end + 1e-6
            });
            if let Some(host) = host {
                set_piece = J::obj([
                    ("name", J::from("tile-ring")),
                    ("shot", J::from(host.n)),
                    ("at", J::Num(round(host.start + 0.3))),
                    ("dur", J::Num(round(jmin(3.2, host.end - host.start - 0.3)))),
                ]);
                set_piece_name = Some("tile-ring");
            }
        }
        Some("rgb-split-hit") if hits.is_empty() && drop_shot.is_some() && !drop_marked => {
            hits.push(hit_of(&p, "rgb-split"));
            set_piece = J::obj([
                ("name", J::from("rgb-split-hit")),
                ("shot", J::from(p.shots[drop_shot.unwrap_or(0)].n)),
                ("at", J::from(drop_at)),
            ]);
            set_piece_name = Some("rgb-split-hit");
        }
        _ => {}
    }

    // ---- the deck's other cards ----
    let mut handled: HashSet<String> = p.style.cards_used.iter().cloned().collect();
    if let Some(name) = set_piece_name {
        handled.insert(name.into());
    }
    handled.insert("tile-ring".into());
    handled.insert("rgb-split-hit".into());
    let mut dealt: Vec<String> = deck_tags(deck);
    if let Some(piece) = deck
        .and_then(|d| d.get("setPiece"))
        .filter(|s| truthy(Some(s)))
    {
        dealt.push(text_of(piece.get("name")));
    }
    dealt.retain(|card| !handled.contains(card));
    let cards_value = input.get("cards");
    let wanted: Vec<String> = if cards_value == Some(&Value::Bool(false)) {
        Vec::new()
    } else {
        let mut list = dealt;
        if let Some(extra) = cards_value.and_then(Value::as_array) {
            list.extend(extra.iter().map(|v| text_of(Some(v))));
        }
        list
    };
    let gap = num(input, "cardGap").unwrap_or(if accents {
        super::cards::CARD_GAP / 2.0
    } else {
        super::cards::CARD_GAP
    });
    let cards: Option<Cards> = if wanted.is_empty() {
        None
    } else {
        let sections: Option<Vec<f64>> = p
            .song
            .as_ref()
            .map(|s| s.sections.iter().map(|part| part.from).collect());
        // rgb-split-hit animates scaleX/scaleY from `at` to `at + 0.42` (Kick 0.08 + Settle 0.34).
        let rgb_split_hits: Vec<(usize, f64, f64)> = hits
            .iter()
            .filter_map(|h| match (h.get("kind"), h.get("shot"), h.get("at")) {
                (Some(J::Str(kind)), Some(J::Num(shot_n)), Some(J::Num(at)))
                    if kind == "rgb-split" =>
                {
                    Some((*shot_n as usize, *at, *at + 0.42))
                }
                _ => None,
            })
            .collect();
        Some(place_cards_with_hits(
            &mut p.shots,
            title.as_ref().map(|t| (t.at, t.dur)),
            end_card_at,
            sections.as_deref(),
            &wanted,
            drop_at,
            gap,
            &rgb_split_hits,
        ))
    };

    // ---- the plan in words ----
    let mut lines: Vec<String> = Vec::new();
    let describe = |p: &Planner, shot: &Shot| -> String {
        let clip = p.clip(&shot.clip);
        let moment = &shot.moment;
        let said = if shot.speech {
            format!(
                ", says \"{}\"",
                slice16(moment.text.as_deref().unwrap_or("undefined"), 48)
            )
        } else {
            format!(", {}", moment.why)
        };
        let by = match shot.transition_kind() {
            Some(kind) if kind != "cut" && kind != "title" => format!(" in by {kind}"),
            _ => String::new(),
        };
        format!(
            "{}-{} s {} {}-{} s ({}{}; score {}: hook {}, flow {}, value {}){}",
            js_num(shot.start),
            js_num(shot.end),
            clip.name.as_deref().unwrap_or("undefined"),
            js_num(shot.in_),
            js_num(round(shot.in_ + shot.end - shot.start)),
            shot.layout_kind(),
            said,
            js_num(moment.score),
            js_num(moment.hook),
            js_num(moment.flow),
            js_num(moment.value),
            by
        )
    };
    let music_words = if music_plan.is_some() {
        let bpm = grid.map(|g| g.bpm).filter(|b| *b != 0.0 && !b.is_nan());
        let drop_words = match music_drop {
            Some(drop) => format!(
                ", its drop at {} s ({} dB up{})",
                js_num(drop),
                music_rise.map_or("null".into(), js_num),
                if real_drop {
                    ""
                } else {
                    ", too small for a hit"
                }
            ),
            None => String::new(),
        };
        format!(
            ", music from {} s{}{}",
            js_num(music_offset),
            bpm.map_or(String::new(), |b| format!(" at {} BPM", js_num(b))),
            drop_words
        )
    } else {
        ", no music".to_string()
    };
    lines.push(format!(
        "treatment {treatment}: {}; {} s{music_words}",
        p.style.line,
        js_num(duration)
    ));
    let opens = if opening.kind == "speech" {
        format!(
            "\"{}\"",
            slice16(opening.text.as_deref().unwrap_or("undefined"), 60)
        )
    } else {
        opening.why.clone()
    };
    lines.push(format!("opens on: {opens} (hook {})", js_num(opening.hook)));
    for shot in &p.shots {
        lines.push(format!("shot {}: {}", shot.n, describe(&p, shot)));
    }
    if let Some(title) = &title {
        lines.push(format!(
            "title \"{}\" ({}) at {} s",
            title.text,
            title.kind,
            js_num(title.at)
        ));
    }
    lines.push(format!(
        "end card at {} s{}",
        js_num(end_card_at),
        end_card_text
            .as_ref()
            .filter(|t| !t.is_empty())
            .map_or(String::new(), |t| format!(": \"{t}\""))
    ));
    if let Some(deck) = deck {
        let builds = if p.style.cards_used.is_empty() {
            "none of its cards".to_string()
        } else {
            p.style.cards_used.join(", ")
        };
        let piece = match &p.style.set_piece {
            Some(name) if !name.is_empty() => {
                format!(
                    "; set piece {name}{}",
                    if set_piece_name.is_some() {
                        ""
                    } else {
                        " (no shot fits it; left out)"
                    }
                )
            }
            _ => String::new(),
        };
        lines.push(format!(
            "deck {}: builds {builds}{piece}",
            text_of(deck.get("seed"))
        ));
    }
    lines.extend(card_lines(cards.as_ref()));
    let left = moments.iter().filter(|m| !p.used.contains(&m.id)).count();
    lines.push(format!(
        "moments: {} over the bar ({}), {} used, {} left out",
        moments.len(),
        js_num(KEEP_BAR),
        p.shots.len(),
        left
    ));
    let quote = |text: &str| -> String {
        let clean = text.replace('"', "'");
        format!(
            "\"{}{}\"",
            slice16(&clean, 50),
            if len16(text) > 50 { "..." } else { "" }
        )
    };
    let layer_of = |shot: &Shot| {
        if shot.layout_kind() == "fill" || shot.loose() {
            format!("shot-{}", shot.n)
        } else {
            format!("shot-{}-clip", shot.n)
        }
    };
    let heard_shots: Vec<&Shot> = p.shots.iter().filter(|s| s.speech).collect();
    let mut spoken_lines: Vec<String> = Vec::new();
    if !heard_shots.is_empty() {
        let listed: Vec<String> = heard_shots
            .iter()
            .take(5)
            .map(|shot| {
                format!(
                    "{} {}-{} s ({})",
                    quote(shot.moment.text.as_deref().unwrap_or("undefined")),
                    js_num(shot.start),
                    js_num(round(jmin(
                        shot.end,
                        shot.start + shot.moment.out - shot.in_
                    ))),
                    layer_of(shot)
                )
            })
            .collect();
        let more = if heard_shots.len() > 5 {
            format!(" +{} more", heard_shots.len() - 5)
        } else {
            String::new()
        };
        spoken_lines.push(format!(
            "lines heard: {}{more}; up to one per {} s, compose lines:<number, [texts] or false> sets it",
            listed.join(" \u{b7} "),
            js_num(LINE_EVERY)
        ));
    } else if !line_candidates.is_empty() {
        let why = if lines_off {
            "lines is false".to_string()
        } else {
            format!("none scored {}+ or fit the time", js_num(SPEECH_BAR))
        };
        spoken_lines.push(format!(
            "lines heard: none of {} ({why}); compose lines:[<text>] keeps one",
            line_candidates.len()
        ));
    }
    let not_used: Vec<&super::lines::Ranked> = line_pick
        .left
        .iter()
        .filter(|e| !p.used.contains(&e.moment.id))
        .collect();
    let left_out: Vec<String> = not_used
        .iter()
        .take(3)
        .map(|entry| {
            let moment = &entry.moment;
            let host = p.shots.iter().find(|shot| {
                !shot.speech
                    && shot.clip == moment.clip
                    && shot.freeze_at.is_none()
                    && shot.ramp.is_none()
                    && moment.in_ >= shot.in_ - 0.05
                    && moment.out <= shot.in_ + shot.end - shot.start + 0.05
            });
            let text = moment.text.as_deref().unwrap_or("undefined").replace('"', "'");
            match host {
                Some(host) => format!(
                    "{} edit {{\"ops\":[{{\"op\":\"keep_line\",\"layer\":\"{}\",\"line\":\"{text}\"}}]}}",
                    quote(&text),
                    layer_of(host)
                ),
                None => format!("{} compose lines:[\"{text}\"]", quote(&text)),
            }
        })
        .collect();
    if !left_out.is_empty() {
        spoken_lines.push(format!(
            "lines left out ({}): {}",
            not_used.len(),
            left_out.join(" \u{b7} ")
        ));
    }
    if !line_pick.missing.is_empty() {
        let missing: Vec<String> = line_pick.missing.iter().take(3).map(|t| quote(t)).collect();
        spoken_lines.push(format!(
            "lines not heard in the clips: {}; look {{mode:\"source\"}} lists what each clip says",
            missing.join(", ")
        ));
    }

    let mut runs = J::Null;
    if let Some(pace) = pace {
        let lengths: Vec<f64> = p
            .shots
            .iter()
            .filter(|s| s.role == "body" && !s.speech)
            .skip(1)
            .map(|s| s.end - s.start)
            .collect();
        let run_list = runs_of(&lengths, beat);
        let lead = if song_on {
            format!(
                "{} pace over the song's sections: their beat ranges x{}",
                pace_name.unwrap_or(""),
                js_num(song_scale)
            )
        } else {
            pace.line.to_string()
        };
        let described: Vec<String> = run_list
            .iter()
            .map(|(b, count)| format!("{count}x{}", b.map_or("?".to_string(), js_num)))
            .collect();
        lines.push(format!(
            "{lead}; runs {} beats; {accent_count} downbeat accents",
            described.join(", ")
        ));
        runs = runs_json(&run_list);
    } else if accents {
        lines.push(format!("{accent_count} downbeat accents"));
    }
    let mut song_plan = J::Null;
    if let Some(song) = &p.song {
        let in_body: Vec<&super::pace::Seam> = song
            .seams
            .iter()
            .filter(|s| s.at > title_at + 1e-6 && s.at <= body_end + 1e-6)
            .collect();
        let locked: Vec<&super::pace::Seam> = in_body
            .iter()
            .copied()
            .filter(|seam| {
                p.shots
                    .iter()
                    .any(|shot| shot.n > 1 && (shot.start - seam.at).abs() <= SEAM)
            })
            .collect();
        let sections: Vec<&super::pace::Section> = song
            .sections
            .iter()
            .filter(|part| part.to > title_at && part.from < body_end)
            .collect();
        song_plan = J::obj([
            (
                "seams",
                J::Arr(in_body.iter().map(|s| s.to_json()).collect()),
            ),
            (
                "locked",
                J::Arr(locked.iter().map(|s| s.to_json()).collect()),
            ),
            (
                "rests",
                J::Arr(song.rests.iter().map(|r| r.to_json()).collect()),
            ),
            (
                "sections",
                J::Arr(sections.iter().map(|s| s.to_json()).collect()),
            ),
        ]);
        let held = p
            .shots
            .iter()
            .filter(|s| s.role == "body" && s.freeze_at.is_some())
            .count();
        let locked_words = if locked.is_empty() {
            String::new()
        } else {
            format!(
                " ({})",
                locked
                    .iter()
                    .map(|s| format!("{} {}", s.kind, js_num(s.at)))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        let section_words: Vec<String> = sections
            .iter()
            .map(|part| {
                format!(
                    "{} {}-{} beats a shot{}",
                    part.kind,
                    js_num(part.beats[0]),
                    js_num(part.beats[1]),
                    if part.smooth { " smooth" } else { "" }
                )
            })
            .collect();
        let rests = song.rests.len();
        let rest_words = if rests > 0 {
            format!(
                "; held through {rests} rest{} to the return",
                if rests > 1 { "s" } else { "" }
            )
        } else {
            String::new()
        };
        let held_words = if held > 0 {
            format!(
                "; {held} shot{} hold{} its clip's last frame to the cut",
                if held > 1 { "s" } else { "" },
                if held > 1 { "" } else { "s" }
            )
        } else {
            String::new()
        };
        lines.push(format!(
            "song seams: cuts on {} of {}{locked_words}; sections {}{rest_words}{held_words}",
            locked.len(),
            in_body.len(),
            section_words.join(", ")
        ));
        if let Some(burst) = &p.burst {
            lines.push(format!(
                "burst {}-{} s: {} shots on the hits of a dense passage ({} hits a beat)",
                js_num(round(burst.from)),
                js_num(round(burst.to)),
                burst.cuts.len() + 1,
                js_num(burst.density)
            ));
        }
        if !snaps.is_empty() {
            let listed: Vec<String> = snaps
                .iter()
                .take(4)
                .map(|[n, at, hit, early]| {
                    let early_words = if *early != 0.0 {
                        format!(", {} frames early", js_num(*early))
                    } else {
                        String::new()
                    };
                    format!(
                        "shot {} {} s (impact on the hit at {} s{early_words})",
                        js_num(*n),
                        js_num(*at),
                        js_num(*hit)
                    )
                })
                .collect();
            lines.push(format!(
                "cuts on footage impacts: {}{} ({})",
                snaps.len(),
                if snaps.len() > 4 { ", the first 4" } else { "" },
                listed.join(", ")
            ));
        }
    }

    let title_json = title.as_ref().map_or(J::Null, |t| {
        J::obj([
            ("kind", J::from(t.kind)),
            ("text", J::from(t.text.as_str())),
            ("at", J::Num(t.at)),
            ("dur", J::Num(t.dur)),
            ("over", J::from(t.over)),
            ("enter", J::from(t.enter.as_str())),
        ])
    });
    let end_card = J::obj([
        ("at", J::Num(end_card_at)),
        ("text", J::from(end_card_text)),
        ("sub", J::from(end_card_sub)),
    ]);
    let music_json = music_plan.map_or(J::Null, |plan| {
        J::Obj(plan.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    });
    let mut out = J::obj([
        ("duration", J::Num(duration)),
        ("treatment", J::from(treatment)),
        ("style", p.style.to_json()),
        ("frame", J::from(&frame_value)),
        ("music", music_json),
        ("voice", voice_plan),
        ("shots", J::Arr(p.shots.iter().map(Shot::to_json).collect())),
        ("captions", J::Arr(captions)),
        ("title", title_json),
        ("endCard", end_card),
        ("hits", J::Arr(hits)),
        ("setPiece", set_piece),
        ("cards", cards.as_ref().map_or(J::Null, Cards::to_json)),
        ("words", J::from(lines)),
        ("spokenLines", J::from(spoken_lines)),
        ("opening", J::from(opening.kind.as_str())),
        ("pace", input.get("pace").map_or(J::Null, J::from)),
        ("runs", runs),
        ("song", song_plan),
        ("burst", p.burst.as_ref().map_or(J::Null, Passage::to_json)),
        (
            "snaps",
            J::Arr(
                snaps
                    .iter()
                    .map(|[n, at, hit, early]| {
                        J::obj([
                            ("shot", J::Num(*n)),
                            ("at", J::Num(*at)),
                            ("hit", J::Num(*hit)),
                            ("early", J::Num(*early)),
                        ])
                    })
                    .collect(),
            ),
        ),
    ]);
    let has_direction_fields = input.get("palette").is_some()
        || input.get("colors").is_some()
        || input.get("look").is_some()
        || input.get("world").is_some()
        || input.get("brand").is_some()
        || input.get("direction").is_some()
        || input.get("typography").is_some()
        || input.get("fonts").is_some();
    if let Some(palette) = resolve_palette(Some(input), seed) {
        out.set("palette", palette.to_json());
    }
    if has_direction_fields {
        let resolved_brand = footage_brand_with_direction(treatment, seed, true, Some(input));
        out.set("brand", J::from(&resolved_brand));
    }
    Ok((out.to_value(), card_lines(cards.as_ref())))
}
