//! A song cut by whole phrases (`fit_music {plan:"phrases"}`): it starts where a part of the song
//! starts, plays whole groups of bars untouched, and ends on its own last chord, which rings out.
//! The song never changes speed: the picture does, a little.

use std::collections::HashSet;

use kino_anim::Bent;
use kino_schema::{Document, LayerType, Scene, SceneBend};
use serde::{Deserialize, Serialize};

use crate::AudioPlanError;
use crate::beats::{Onset, bar_index_at};
use crate::common::round3;
use crate::music::{
    FitMusicOp, FitMusicPiece, FitMusicPlan, FitMusicPlanInput, MusicMap, PlacedSection,
    SectionPart, SongShape, build_music_map, fit_fail, latest_start_in_scene, place_sections,
};
use crate::song_map::alike;

/// The last chord is a hit at least this strong, with none after it over `STILL`.
const CHORD: f64 = 0.3;
const STILL: f64 = 0.12;
/// The hits of one strummed chord lie this close together, in seconds.
const STRUM: f64 = 0.25;
/// How long a last chord rings at least, and at most in a cut.
pub(crate) const RING_LEAST: f64 = 0.6;
const RING_MOST: f64 = 3.0;
/// How much slower or faster the picture may run.
const SLOWEST: f64 = 0.86;
const FASTEST: f64 = 1.16;
/// The song's groove plays at least this many bars after the payoff.
const AFTER_BARS: usize = 1;
const FEWEST_BARS: usize = 4;
/// How alike the chord at a join and the bar it replaces are at least, 0 to 1.
const JOIN_CHORDS: f64 = 0.7;
/// Bars this much under the loud ones (energy 0 to 100) are quiet.
const QUIET_UNDER: f64 = 12.0;
/// More of the cut than this in quiet bars and the music seems to give up under the picture, as a
/// song's long outro does.
const QUIET_SHARE: f64 = 0.15;
/// The last chord sits this many dB under the bars before it, raised by `LIFT` at most.
const CHORD_UNDER: f64 = 2.0;
const LIFT: f64 = 4.0;
/// One step of a map's energy (0 to 100) in dB.
const ENERGY_DB: f64 = 0.24;
/// A joined chord starts this much before it is struck, and the bars before it stop there.
const LEAD: f64 = 0.012;
const JOIN_FADE: f64 = 0.005;
const RING_FADE: f64 = 1.1;
/// A sound longer than this is speech or a place, not an effect that can move with the picture.
const EFFECT: f64 = 4.0;
/// A song second this near names the bar line for `drop`.
const NEAR: f64 = 1.0;

/// When the song's last chord is struck, for a song that lets it ring out alone. A song that fades
/// out has more hits after its last strong one.
pub fn last_chord(onsets: &[Onset], end: f64) -> Option<f64> {
    let weight = |hit: &Onset| hit.weight.unwrap_or(0.0);
    let chord = onsets.iter().rev().find(|hit| weight(hit) >= CHORD)?.time;
    let alone = !(onsets.iter()).any(|hit| hit.time > chord + STRUM && weight(hit) >= STILL);
    (alone && end - chord >= RING_LEAST).then_some(chord)
}

/// What the song is cut for.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Picture {
    pub seconds: f64,
    /// When its key moment lands.
    pub payoff: f64,
    /// When its last move starts; then it stands still.
    pub last: f64,
}

/// Where the song plays, in song seconds, and how the picture runs with it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PhraseCut {
    /// The unbroken stretch: from a bar line to a bar line, or on to the last chord's ring.
    pub from: f64,
    pub to: f64,
    /// The last chord, when it is joined on at `to`.
    pub chord: Option<f64>,
    /// How long the last chord rings.
    pub ring: f64,
    /// The bar line of the song that the payoff lands on.
    pub payoff: f64,
    pub bars: usize,
    /// How fast the picture runs up to the payoff, and after it.
    pub speed: [f64; 2],
    /// How many dB the joined last chord is raised.
    pub lift: f64,
    pub cost: f64,
    pub picture: Picture,
}

impl PhraseCut {
    /// How long the song, and so the video, is.
    pub fn seconds(&self) -> f64 {
        let ring = if self.chord.is_some() { self.ring } else { 0.0 };
        round3(self.to - self.from + ring)
    }

    /// The plan in one line, for a receipt of another plan.
    pub(crate) fn offer(&self) -> String {
        format!(
            "phrases: whole bars to the song's last chord, {}; the drawn picture follows the song and gets {} s long",
            self.joins(),
            self.seconds()
        )
    }

    pub fn joins(&self) -> &'static str {
        if self.chord.is_some() {
            "one join, on a bar line"
        } else {
            "no cut"
        }
    }

    /// The volume factor of the song's piece `number`.
    pub(crate) fn gain(&self, number: usize) -> f64 {
        if number == 0 {
            1.0
        } else {
            round3(10f64.powf(self.lift / 20.0))
        }
    }

    /// `[scene second, second of the motion, speed]`: up to the payoff, after it, then still.
    fn knots(&self) -> Vec<[f64; 3]> {
        let Picture {
            seconds, payoff, ..
        } = self.picture;
        let lands = self.payoff - self.from;
        let (early, late) = (payoff / lands, self.speed[1]);
        let done = lands + (seconds - payoff) / late;
        vec![
            [0.0, 0.0, early],
            [lands, payoff, early],
            [lands, payoff, late],
            [done, seconds, late],
            [done, seconds, 0.0],
        ]
    }

    fn pieces(&self) -> Vec<FitMusicPiece> {
        let piece = |from: f64, to: f64, at: f64, fade_in: f64, fade_out: f64| FitMusicPiece {
            from: round3(from),
            to: round3(to),
            at: round3(at),
            fade_in,
            fade_out,
            fade_ease: None,
        };
        let long = self.to - self.from;
        let rings = |mut last: FitMusicPiece| {
            last.fade_out = RING_FADE.min(self.ring / 2.0);
            last.fade_ease = Some("ease-in".to_string());
            last
        };
        match self.chord {
            None => vec![rings(piece(self.from, self.to, 0.0, JOIN_FADE, 0.0))],
            Some(chord) => vec![
                piece(self.from, self.to - LEAD, 0.0, JOIN_FADE, JOIN_FADE),
                rings(piece(
                    chord - LEAD,
                    chord + self.ring,
                    long - LEAD,
                    JOIN_FADE,
                    0.0,
                )),
            ],
        }
    }
}

/// The scene second at which `knots` show `time` of the motion.
fn shown_at(knots: &[[f64; 3]], time: f64) -> f64 {
    let pair = (knots.windows(2)).find(|k| k[1][1] > k[0][1] && time <= k[1][1]);
    let at = match pair {
        Some(k) => k[0][0] + (time - k[0][1]) * (k[1][0] - k[0][0]) / (k[1][1] - k[0][1]),
        None => knots.last().map_or(time, |k| k[0] + (time - k[1]).max(0.0)),
    };
    round3(at)
}

/// Moves the sound effects and the marked times of a scene, as its picture moves.
fn move_sounds(doc: &mut Document, scene: usize, songs: &HashSet<String>, to: impl Fn(f64) -> f64) {
    let layers = doc.scenes[scene].layers.iter_mut();
    for layer in layers.filter(|l| l.layer_type == LayerType::Audio && !songs.contains(&l.id)) {
        layer.media_start = to(layer.media_start);
    }
    for cue in doc.cues.iter_mut().flatten() {
        if cue.layer.is_none() && !cue.name.starts_with("song-") {
            cue.time = to(cue.time);
        }
    }
}

/// The picture of `scene` runs with the song: its length is the song's, its motion is bent.
pub(crate) fn follow(doc: &mut Document, scene: usize, songs: &HashSet<String>, cut: &PhraseCut) {
    let fps = doc
        .fps
        .map(|f| f.as_f64())
        .filter(|&f| f > 0.0)
        .unwrap_or(30.0);
    let knots = cut.knots();
    move_sounds(doc, scene, songs, |time| shown_at(&knots, time));
    let scene = &mut doc.scenes[scene];
    scene.duration = round3((cut.seconds() * fps).ceil() / fps);
    scene.time_bend = Some(SceneBend {
        knots,
        only: None,
        keep: Vec::new(),
        fitted: Some(true),
    });
}

/// Takes off what an earlier `follow` did, so a fit starts from the picture as written. The op's
/// times, seconds of the scene as it is, become seconds of that picture. None when nothing was bent.
pub(crate) fn straighten(doc: &mut Document, scene: usize, op: &FitMusicOp) -> Option<FitMusicOp> {
    let bend = doc.scenes[scene].time_bend.as_ref();
    let knots = bend.filter(|b| b.fitted == Some(true))?.knots.clone();
    let written = |time: f64| round3(Bent::straight(time).by(&knots).time);
    let head = |l: &kino_schema::Layer| {
        l.id == op.layer_id || crate::common::fit_music_head(l) == Some(op.layer_id.as_str())
    };
    let songs = doc.scenes[scene].layers.iter().filter(|l| head(l));
    let songs: HashSet<String> = songs.map(|l| l.id.clone()).collect();
    move_sounds(doc, scene, &songs, written);
    doc.scenes[scene].duration = knots.last().map_or(0.0, |k| k[1]);
    doc.scenes[scene].time_bend = None;
    let mut op = op.clone();
    for time in [&mut op.payoff, &mut op.turn, &mut op.end]
        .into_iter()
        .flatten()
    {
        *time = written(*time);
    }
    Some(op)
}

/// Why the picture of `scene` cannot follow the song.
fn stands_still(scene: &Scene, songs: &HashSet<String>) -> Option<String> {
    if scene.time_bend.is_some() {
        return Some("its time is bent already (bend_time {remove:true} takes that off)".into());
    }
    let others = scene.layers.iter().filter(|l| !songs.contains(&l.id));
    for layer in others.filter(|l| crate::common::layer_enabled(l)) {
        let what = match layer.layer_type {
            LayerType::Video if layer.volume > 0.0 => "is a clip with its own sound",
            LayerType::Audio if layer.media_duration > EFFECT => "is a long sound",
            LayerType::Camera if !layer.animations.is_empty() => "is a camera that moves",
            _ => continue,
        };
        return Some(format!("\"{}\" {what}", layer.name));
    }
    None
}

/// The picture of `scene`, which nobody speaks in, as a song has to meet it: its key moment is at
/// `payoff`, else where its last move starts. An error says why it cannot follow a song.
pub fn picture_of(doc: &Document, scene: &Scene, payoff: Option<f64>) -> Result<Picture, String> {
    let songs = (scene.layers.iter())
        .filter(|layer| crate::common::is_music_layer(layer, scene, None, false))
        .map(|layer| layer.id.clone())
        .collect();
    if let Some(why) = stands_still(scene, &songs) {
        return Err(why);
    }
    let seconds = scene.duration;
    let (last, _) = latest_start_in_scene(doc, scene, &songs, seconds);
    let payoff = payoff.unwrap_or(last);
    if payoff <= 0.0 || payoff >= seconds {
        return Err("nothing moves in it yet".into());
    }
    Ok(Picture {
        seconds,
        payoff,
        last,
    })
}

/// Why a song has no cut by whole phrases.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoCut {
    NoBars,
    /// Only its start was measured, so its ending is not known.
    EndingUnheard,
    NoLastChord,
    NoPhrasesFit,
}

impl std::fmt::Display for NoCut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NoBars => "the song has no measured bars",
            Self::EndingUnheard => "only the song's start was measured, not its ending",
            Self::NoLastChord => {
                "the song has no last chord that rings out alone (it fades, or stops)"
            }
            Self::NoPhrasesFit => {
                "no whole phrases of the song fit the picture's length and payoff"
            }
        })
    }
}

/// The song's map, its last chord, and its cuts for `picture`, the best first (never empty).
pub fn song_cuts(
    shape: &SongShape,
    picture: Picture,
    drop: Option<f64>,
) -> Result<(MusicMap, f64, Vec<PhraseCut>), NoCut> {
    let map = build_music_map(shape, "")
        .filter(|map| map.chroma.is_some())
        .ok_or(NoCut::NoBars)?;
    if !shape.whole {
        return Err(NoCut::EndingUnheard);
    }
    let chord = map.chord.ok_or(NoCut::NoLastChord)?;
    let last = shape.bars.as_ref().and_then(|bars| bars.last.as_ref());
    let end = last.and_then(|last| last.end).unwrap_or(map.seconds);
    let cuts = phrase_cuts(&map, chord, end, picture, drop);
    if cuts.is_empty() {
        return Err(NoCut::NoPhrasesFit);
    }
    Ok((map, chord, cuts))
}

/// Plan "phrases": the best cut by whole phrases, and how the picture follows it.
pub(crate) fn plan_phrases(
    op: &FitMusicOp,
    input: &FitMusicPlanInput,
    scene: &Scene,
    songs: &HashSet<String>,
) -> Result<FitMusicPlan, AudioPlanError> {
    const ELSE: &str = "use plan \"stretch\" or \"recut\"";
    if op.end.is_some() {
        return Err(fit_fail(
            "plan \"phrases\" ends on the song's last chord: leave end out.",
        ));
    }
    if let Some(why) = stands_still(scene, songs) {
        return Err(fit_fail(format!(
            "plan \"phrases\" moves the picture to the song, and this scene cannot move: {why}. {ELSE}."
        )));
    }
    let picture = Picture {
        seconds: scene.duration,
        payoff: input.payoff,
        last: input.floor,
    };
    let (map, chord, cuts) = song_cuts(&op.shape, picture, op.drop).map_err(|why| {
        fit_fail(match why {
            NoCut::NoPhrasesFit => format!(
                "no whole phrases of the song fit {} s with the payoff at {} s: move the payoff, or {ELSE}.",
                round3(picture.seconds),
                round3(picture.payoff)
            ),
            why => format!("{why}: {ELSE}."),
        })
    })?;
    let cut = cuts[0].clone();
    let pieces = cut.pieces();
    let lands = round3(cut.payoff - cut.from);
    let parts: Vec<SectionPart> = (map.sections.iter().filter(|part| part.bar > 0))
        .map(|part| SectionPart {
            kind: part.kind.clone(),
            at: part.from,
            heard: part.from,
            weight: None,
        })
        .collect();
    let mut sections = place_sections(&parts, &input.seams, &pieces, lands, None);
    let struck = cut.chord.map_or(chord - cut.from, |_| cut.to - cut.from);
    sections.push(PlacedSection {
        at: round3(struck),
        kind: "ending".to_string(),
        weight: None,
        label: Some("the last chord".to_string()),
    });
    sections.sort_by(|a, b| a.at.total_cmp(&b.at));
    let percent = |speed: f64| format!("{}%", (speed * 100.0).round());
    let mut notes = vec![
        format!(
            "{} whole bars, then the song's own last chord at {} s ({})",
            cut.bars,
            round3(struck),
            cut.joins()
        ),
        format!(
            "the picture follows the song: {} s long (was {} s), the payoff at {lands} s (was {} s), at {} speed before it and {} after; sound effects moved along. The song plays as recorded",
            cut.seconds(),
            round3(picture.seconds),
            round3(picture.payoff),
            percent(picture.payoff / (cut.payoff - cut.from)),
            percent(cut.speed[1]),
        ),
    ];
    let others: Vec<String> = (cuts.iter().skip(1))
        .map(|c| {
            format!(
                "drop:{} (song from {} s, {})",
                round3(c.payoff),
                round3(c.from),
                c.joins()
            )
        })
        .collect();
    if !others.is_empty() {
        notes.push(format!("other cuts of this song: {}", others.join(", ")));
    }
    Ok(FitMusicPlan {
        ending: Some(round3(struck)),
        pieces,
        sections,
        notes,
        facts: None,
        close: None,
        picture: Some(cut),
    })
}

/// How well a bar starts a part of the song: 0 best, none when it lies inside a phrase.
fn start_cost(map: &MusicMap, bar: usize) -> Option<f64> {
    if map.sections.iter().any(|part| part.bar == bar) {
        return Some(if bar <= 1 { 0.0 } else { 0.2 });
    }
    match (bar + 4 - map.phrase.four) % 4 {
        0 => Some(0.4),
        2 => Some(0.9),
        _ => None,
    }
}

/// How well the key moment sits on `bar`, which comes `after` bars into the cut.
fn payoff_cost(map: &MusicMap, bar: usize, after: usize) -> f64 {
    let energy = |b: usize| f64::from(map.energy.get(b).copied().unwrap_or(0));
    let lands = match (map.sections.iter()).find(|part| part.bar == bar) {
        Some(part) if part.kind == "drop" || part.kind == "chorus" => -1.0,
        Some(_) => -0.3,
        None => 0.0,
    };
    let whole = match after % 4 {
        0 => 0.0,
        2 => 0.3,
        _ => 0.9,
    };
    // A quiet part before it, with the full song back by then, sets it off.
    let quiet =
        (bar.saturating_sub(4.min(after))..bar).any(|b| energy(b) + QUIET_UNDER <= energy(bar));
    lands + whole - if quiet { 0.5 } else { 0.0 }
}

/// The cuts of the song that fit `picture`, the best first. With `drop`, only those that put that
/// second of the song on the payoff.
pub fn phrase_cuts(
    map: &MusicMap,
    chord: f64,
    end: f64,
    picture: Picture,
    drop: Option<f64>,
) -> Vec<PhraseCut> {
    let ring = (end - chord).min(RING_MOST);
    let lines = &map.lines;
    // The bar the last chord opens, or stands in.
    let last = bar_index_at(lines, chord);
    let Picture {
        seconds, payoff, ..
    } = picture;
    let rest = seconds - payoff;
    if payoff <= 0.0 || rest <= 0.0 || last < FEWEST_BARS {
        return Vec::new();
    }
    let chroma = |bar: usize| map.chroma.as_ref().and_then(|list| list.get(bar));
    // How many dB the last chord's bar lies under the four bars before a join.
    let under = |leave: usize| {
        let energy = |bar: usize| map.energy.get(bar).map_or(0.0, |&e| f64::from(e));
        let before: f64 = (leave - FEWEST_BARS..leave).map(energy).sum();
        (before / FEWEST_BARS as f64 - energy(last)) * ENERGY_DB
    };
    let mut levels: Vec<u8> = map.energy[..map.energy.len().min(last)].to_vec();
    levels.sort_unstable();
    let loud = f64::from(levels.get(levels.len() * 3 / 4).copied().unwrap_or(0));
    let quiet =
        |bar: usize| f64::from(map.energy.get(bar).copied().unwrap_or(0)) + QUIET_UNDER <= loud;
    let mut found: Vec<PhraseCut> = Vec::new();
    for first in 0..last {
        let from = lines[first];
        let Some(starts) = start_cost(map, first).filter(|_| from >= -0.01) else {
            continue;
        };
        for hit in first + FEWEST_BARS..=last - AFTER_BARS {
            let early = payoff / (lines[hit] - from);
            if early > FASTEST {
                continue;
            }
            if early < SLOWEST {
                break;
            }
            if drop.is_some_and(|drop| (lines[hit] - drop).abs() > NEAR) {
                continue;
            }
            let weak = if quiet(hit) { 1.0 } else { 0.0 };
            let lands = payoff_cost(map, hit, hit - first) + weak;
            for leave in hit + AFTER_BARS..=last {
                let through = leave == last;
                // The song is left only where a phrase ends.
                if !through && leave % 4 != map.phrase.four {
                    continue;
                }
                let to = if through { chord } else { lines[leave] };
                let tail = to - lines[hit] + ring;
                // The picture runs on after the payoff and stands still while the chord rings.
                let late = (rest / tail).clamp(SLOWEST, FASTEST);
                if rest / late > tail + 1e-6 {
                    continue;
                }
                // The last move lands on the last chord, not long before it.
                let apart = (tail - ring) - (picture.last.max(payoff) - payoff) / late;
                let join = if through {
                    0.0
                } else {
                    let (Some(would), Some(chord)) = (chroma(leave), chroma(last)) else {
                        continue;
                    };
                    let chords = alike(would, chord).unwrap_or(0.0);
                    if chords < JOIN_CHORDS {
                        continue;
                    }
                    0.6 + 3.0 * (1.0 - chords)
                };
                let thin = (first..leave).filter(|&bar| quiet(bar)).count() as f64;
                let thin = (thin / (leave - first) as f64 - QUIET_SHARE).max(0.0);
                found.push(PhraseCut {
                    from,
                    to: if through { chord + ring } else { to },
                    chord: (!through).then_some(chord),
                    ring,
                    payoff: lines[hit],
                    bars: leave - first,
                    speed: [round3(early), round3(late)],
                    lift: if through {
                        0.0
                    } else {
                        (under(leave) - CHORD_UNDER).clamp(0.0, LIFT)
                    },
                    picture,
                    cost: starts
                        + lands
                        + join
                        + 4.0 * early.ln().abs()
                        + 2.0 * late.ln().abs()
                        + 0.8 * apart.abs()
                        + 5.0 * thin,
                });
            }
        }
    }
    found.sort_by(|a, b| a.cost.total_cmp(&b.cost).then(a.from.total_cmp(&b.from)));
    // Each start once, so the list offers different parts of the song.
    let mut kept: Vec<PhraseCut> = Vec::new();
    for cut in found {
        if (kept.iter()).all(|k| (k.from - cut.from).abs() >= 4.0 * map.bar) {
            kept.push(cut);
        }
    }
    kept.truncate(4);
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::music::{FitMusicPlanKind, apply_fit_music};
    use serde_json::json;

    /// 41 bars at 120 beats a minute from 1 s on: a quiet part in bars 20 to 23, the full song from
    /// bar 24, and a last chord on bar 40 that rings for 4 s.
    fn song() -> (SongShape, crate::beats::BeatAnalysis) {
        let line = |bar: usize| 1.0 + 2.0 * bar as f64;
        let level = |bar: usize| match bar {
            20..=23 => -9.0,
            40 => -8.0,
            _ => -1.0,
        };
        let chord = |bar: usize| {
            let on = if bar.is_multiple_of(2) {
                [0, 4, 7]
            } else {
                [2, 5, 9]
            };
            (0..12)
                .map(|n| if on.contains(&n) { 99.0 } else { 5.0 })
                .collect::<Vec<f64>>()
        };
        let shape = json!({ "seconds": 86.0, "whole": true,
            "sections": [{ "kind": "build", "at": 1.0 }, { "kind": "drop", "at": 17.0 },
                { "kind": "break", "at": 41.0 }, { "kind": "drop", "at": 49.0 }],
            "chroma": (0..41).map(chord).collect::<Vec<_>>(),
            "bars": { "lines": (0..41).map(line).collect::<Vec<_>>(),
                "all": (0..41).map(level).collect::<Vec<_>>(),
                "last": { "bar": 41, "end": 85.0, "ends": "fade", "chord": 81.0 } } });
        let hits = (0..=160).map(|beat| {
            json!({ "time": 1.0 + 0.5 * f64::from(beat), "strength": 1.0, "low": 1.0, "weight": 0.8 })
        });
        let beats = json!({ "version": 10, "duration": 86.0, "bpm": 120.0, "period": 0.5,
            "alt": null, "confidence": 1.0, "onsets": hits.collect::<Vec<_>>(),
            "beats": (0..=160).map(|b| 1.0 + 0.5 * f64::from(b)).collect::<Vec<_>>() });
        (
            serde_json::from_value(shape).expect("shape"),
            serde_json::from_value(beats).expect("beats"),
        )
    }

    fn sound(id: &str, start: f64, long: f64) -> kino_schema::Layer {
        let mut layer = kino_schema::create_layer_with_id(LayerType::Audio, id);
        layer.name = id.to_string();
        layer.src = format!("/api/media/{id}.mp3");
        (layer.media_start, layer.media_duration) = (start, long);
        layer
    }

    /// A 25 s scene with the song, another sound, and a mark at 17 s.
    fn scene(other: kino_schema::Layer) -> Document {
        let mut doc = kino_schema::create_document();
        let mut scene = kino_schema::create_scene_with_id("s");
        scene.duration = 25.0;
        scene.layers = vec![sound("song", 0.0, 25.0), other];
        doc.scenes = vec![scene];
        doc.cues = Some(vec![crate::common::make_cue(
            "logo".to_string(),
            17.0,
            kino_schema::CueKind::Marker,
        )]);
        doc
    }

    fn fit(doc: &mut Document, payoff: f64) -> Result<Vec<String>, AudioPlanError> {
        let (shape, analysis) = song();
        let op = FitMusicOp {
            scene_id: "s".into(),
            layer_id: "song".into(),
            payoff: Some(payoff),
            turn: None,
            end: None,
            plan: Some(FitMusicPlanKind::Phrases),
            recut: false,
            drop: None,
            pinned: None,
            shape,
            analysis,
        };
        apply_fit_music(doc, &op).map(|receipt| receipt.notes.unwrap_or_default())
    }

    #[test]
    fn a_last_chord_rings_alone_and_a_fade_has_hits_after_it() {
        let hit = |time: f64, weight: f64| Onset {
            time,
            strength: 1.0,
            low: 0.0,
            band: None,
            weight: Some(weight),
        };
        let rings = [hit(1.0, 0.9), hit(2.0, 0.8), hit(2.1, 0.4), hit(4.0, 0.05)];
        assert_eq!(last_chord(&rings, 6.0), Some(2.1));
        let fades = [hit(1.0, 0.9), hit(2.0, 0.5), hit(3.0, 0.25), hit(4.0, 0.15)];
        assert_eq!(last_chord(&fades, 6.0), None);
    }

    #[test]
    fn whole_phrases_play_to_the_last_chord_and_the_picture_follows() {
        let mut doc = scene(sound("click", 17.0, 0.5));
        let before = doc.clone();
        let notes = fit(&mut doc, 17.0).expect("a cut");
        let scene = &doc.scenes[0];
        let pieces: Vec<_> = scene
            .layers
            .iter()
            .filter(|l| l.src.contains("song"))
            .collect();
        // It starts on a bar line and rings out for the 3 s kept of the last chord (at 81 s).
        let first = (pieces[0].media_offset - 1.0) / 2.0;
        assert!((first - first.round()).abs() < 1e-6, "{notes:?}");
        let last = pieces[pieces.len() - 1];
        let stops = last.media_offset + last.media_duration;
        assert!((stops - 84.0).abs() < 0.01, "stops at {stops}: {notes:?}");
        // The payoff, its sound and its mark land together on a bar line.
        let bend = scene.time_bend.as_ref().expect("a bend");
        let lands = shown_at(&bend.knots, 17.0);
        assert!(
            (lands / 2.0 - (lands / 2.0).round()).abs() < 1e-6,
            "{lands}: {notes:?}"
        );
        let click = scene
            .layers
            .iter()
            .find(|l| l.id == "click")
            .expect("click");
        assert!((click.media_start - lands).abs() < 0.002);
        let mark = doc
            .cues
            .iter()
            .flatten()
            .find(|c| c.name == "logo")
            .expect("logo");
        assert!((mark.time - lands).abs() < 0.002);
        // The picture is over before the song is, and never runs far from its own speed.
        assert!(Bent::straight(scene.duration).by(&bend.knots).time >= 25.0 - 1e-6);
        assert!(
            bend.knots[..4]
                .iter()
                .all(|k| (SLOWEST..=FASTEST).contains(&k[2]))
        );
        // The check's joins find nothing to say about a cut that ends on the last chord.
        let map = build_music_map(&song().0, "").expect("a map");
        let maps = std::collections::HashMap::from([(last.src.clone(), map)]);
        let joins = crate::song_joins(scene, &maps);
        let joined = joins.iter().filter(|join| join.left.is_some());
        let flags: Vec<&String> = joined.flat_map(|join| &join.flags).collect();
        assert!(flags.is_empty(), "{flags:?}");
        // Fitted again at the same place, nothing changes.
        let again = doc.clone();
        fit(&mut doc, lands).expect("the same cut");
        assert_eq!(doc.scenes[0].duration, again.scenes[0].duration);
        assert_eq!(doc.scenes[0].time_bend, again.scenes[0].time_bend);
        assert_ne!(before.scenes[0].duration, doc.scenes[0].duration);
    }

    /// A song that thins out for its last 12 bars is not left to run out under the picture: the
    /// full part is joined to the last chord.
    #[test]
    fn a_long_thin_outro_does_not_carry_the_picture() {
        let picture = Picture {
            seconds: 27.0,
            payoff: 22.0,
            last: 23.5,
        };
        let best = |thin: bool| {
            let mut shape = song().0;
            if thin && let Some(bars) = &mut shape.bars {
                bars.all[28..40].fill(-7.0);
            }
            let map = build_music_map(&shape, "").expect("a map");
            phrase_cuts(&map, 81.0, 85.0, picture, None).remove(0)
        };
        assert_eq!(best(false).chord, None);
        assert_eq!(best(true).chord, Some(81.0));
    }

    #[test]
    fn a_scene_with_speech_is_not_bent() {
        let mut doc = scene(sound("voice", 0.0, 12.0));
        let before = doc.clone();
        let error = fit(&mut doc, 17.0).expect_err("refused").to_string();
        assert!(error.contains("voice"), "{error}");
        assert_eq!(doc, before);
    }
}
