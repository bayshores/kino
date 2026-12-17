//! The look board's pace, beat and cue lines (`backend/agent/board-pace.mjs boardPaceLines`) and
//! the Move Bank's line for each song cue (`service-library.mjs bankCueLines`).
//!
//! Facts only: the board's pace beside the project's measured references (`engine/cutFacts.js
//! paceFacts`, `paceLine`, `beatLine`), and what plays on the song's strong cues and the story's
//! (`engine/footage/cueShows.js cueShows`, `cueShowLines`, `boardSpans`, `storyCues`). kino never
//! moves a cut unasked. A cue row's unused scanned shots come from the footage finder's kept scans
//! (`footage_scans::cue_media_for`).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use kino_audio_plan::music::song_plays;
use kino_blocks::footage_plan::cue_shows::{
    Cue, CueFacts, CueRow, CueSpan, ON_CUE_SECONDS, SEEN_MOST, cue_shows,
};
use kino_blocks::footage_plan::pace::{PlayWindow, song_sections_played};
use kino_ml::{MoveBankCatalog, MoveEntry};
use kino_schema::board::{Board, BoardInPoint, BoardShot};
use kino_schema::{Animation, Document, Layer, LayerType, Scene};
use serde_json::Value;

use crate::board_look::num;

/// Beat times listed in the look's text (the snap uses them all, to the board's end).
const TIMES_SHOWN: usize = 7;
const SNAP_CALL: &str = "board {snap:\"beats\"}";
const EPS: f64 = 1e-3;
/// Song cues the Move Bank lines name.
pub(crate) const BANK_CUES: usize = 2;
/// Picks a bank line offers.
const PICKS: usize = 3;

/// `round(value, places)`: `Math.round`, halves up.
fn round_to(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    (value * scale + 0.5).floor() / scale
}

/// `toFixed(2)`.
fn s2(value: f64) -> String {
    format!("{value:.2}")
}

/// `String(round(value, 2))`.
fn s1(value: f64) -> String {
    num(round_to(value, 2))
}

/// `medianOf`: the middle of the finite values, the mean of the two middle ones for an even count.
fn median_of(values: &[f64]) -> Option<f64> {
    let mut sorted: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    sorted.sort_by(f64::total_cmp);
    let half = sorted.len() / 2;
    match sorted.len() {
        0 => None,
        n if n % 2 == 1 => Some(sorted[half]),
        _ => Some((sorted[half - 1] + sorted[half]) / 2.0),
    }
}

// ---- pace facts (engine/cutFacts.js) ------------------------------------------------------------

/// One side's pace: the shots that start on it, their median length and the shots per 10 s.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Side {
    shots: usize,
    median: Option<f64>,
    per10: Option<f64>,
}

fn side(lengths: &[f64], seconds: f64) -> Side {
    Side {
        shots: lengths.len(),
        median: median_of(lengths).map(|m| round_to(m, 2)),
        per10: (seconds > 0.0).then(|| round_to(lengths.len() as f64 / seconds * 10.0, 1)),
    }
}

/// `paceFacts`: the pace of an edit from its cut times, split at `turn` when it falls inside.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PaceFacts {
    turn: Option<f64>,
    all: Side,
    /// (before, after) the turn.
    sides: Option<(Side, Side)>,
}

pub(crate) fn pace_facts(cuts: &[f64], seconds: f64, turn: Option<f64>, start: f64) -> PaceFacts {
    let mut inner: Vec<f64> = cuts
        .iter()
        .copied()
        .filter(|t| *t > start && *t < seconds)
        .collect();
    inner.sort_by(f64::total_cmp);
    let edges: Vec<f64> = std::iter::once(start)
        .chain(inner)
        .chain(std::iter::once(seconds))
        .collect();
    let shots: Vec<(f64, f64)> = edges.windows(2).map(|w| (w[0], w[1] - w[0])).collect();
    let lengths = |keep: &dyn Fn(f64) -> bool| -> Vec<f64> {
        shots
            .iter()
            .filter(|(from, _)| keep(*from))
            .map(|(_, length)| *length)
            .collect()
    };
    let all = side(&lengths(&|_| true), seconds - start);
    let Some(turn) = turn.filter(|t| *t > start && *t < seconds) else {
        return PaceFacts {
            turn: None,
            all,
            sides: None,
        };
    };
    PaceFacts {
        turn: Some(turn),
        all,
        sides: Some((
            side(&lengths(&|from| from < turn), turn - start),
            side(&lengths(&|from| from >= turn), seconds - turn),
        )),
    }
}

fn fixed_or_dash(value: Option<f64>) -> String {
    value.map_or("-".to_string(), s2)
}

fn side_words(facts: &Side) -> String {
    format!(
        "{} shot{}, median {} s, {} per 10 s",
        facts.shots,
        if facts.shots == 1 { "" } else { "s" },
        fixed_or_dash(facts.median),
        facts.per10.map_or("-".to_string(), num)
    )
}

/// `range(values, digits, unit)`: "low to high" of the known values, one value when equal.
fn range_words(values: &[Option<f64>], digits: usize, unit: &str) -> String {
    let known: Vec<f64> = values.iter().flatten().copied().collect();
    let (Some(low), Some(high)) = (
        known.iter().copied().reduce(f64::min),
        known.iter().copied().reduce(f64::max),
    ) else {
        return "null".to_string();
    };
    let to = if low == high {
        String::new()
    } else {
        format!(" to {high:.digits$}")
    };
    format!("{low:.digits$}{to}{unit}")
}

/// `paceLine`: ours, then the references' range (those with a turn, on their after side, when
/// ours has one).
pub(crate) fn pace_line(ours: &PaceFacts, refs: &[PaceFacts], kind: &str) -> String {
    let head = match &ours.sides {
        Some((before, after)) => format!(
            "pace: before the {kind} at {} s {}; after, {}",
            fixed_or_dash(ours.turn),
            side_words(before),
            side_words(after)
        ),
        None => format!("pace: {}", side_words(&ours.all)),
    };
    let used: Vec<&Side> = if ours.sides.is_some() {
        refs.iter()
            .filter_map(|r| r.sides.as_ref().map(|(_, after)| after))
            .collect()
    } else {
        refs.iter().map(|r| &r.all).collect()
    };
    if used.is_empty() {
        return head;
    }
    let medians = range_words(&used.iter().map(|s| s.median).collect::<Vec<_>>(), 2, " s");
    let per10 = range_words(
        &used.iter().map(|s| s.per10).collect::<Vec<_>>(),
        1,
        " per 10 s",
    );
    let plural = if used.len() == 1 { "" } else { "s" };
    let whose = if ours.sides.is_some() {
        format!("your {} reference{plural} after their turn", used.len())
    } else {
        format!("your {} reference{plural}", used.len())
    };
    format!("{head} \u{b7} {whose}: median {medians}, {per10}")
}

/// `beatLine`: the song's measured beat times after the turn, every `beats` beats.
pub(crate) fn beat_line(
    turn: f64,
    beats: usize,
    period: f64,
    times: &[f64],
    why: &str,
    kind: &str,
) -> Option<String> {
    if times.is_empty() {
        return None;
    }
    let every = if beats == 1 {
        "every beat".to_string()
    } else {
        format!("every {beats} beats")
    };
    let listed: Vec<String> = times.iter().copied().map(s2).collect();
    Some(format!(
        "the song's beats after the {kind} at {} s, {every} ({:.3} s; {why}): {} \u{b7} {SNAP_CALL} puts the cuts after it there",
        s2(turn),
        beats as f64 * period,
        listed.join(", ")
    ))
}

// ---- what plays on the cues (engine/footage/cueShows.js) ---------------------------------------

/// `cueShowLines`: one line per cue, then the takes.
pub(crate) fn cue_show_lines(facts: &CueFacts) -> Vec<String> {
    let mut lines: Vec<String> = facts
        .cues
        .iter()
        .map(|row| {
            let head = format!("on the {} at {} s:", row.kind, s2(row.at));
            let Some(shot) = &row.shot else {
                return format!("{head} no shot");
            };
            let shot = match &row.name {
                Some(name) => format!("{shot} ({name})"),
                None => shot.clone(),
            };
            let on_since = row
                .since
                .map(|since| format!("on screen since {} s (no cut on it)", s1(since)));
            let Some(file) = row.file else {
                return match on_since {
                    Some(words) => format!("{head} {shot} {words}"),
                    None => format!("{head} {shot} new (no footage)"),
                };
            };
            let fresh = fresh_words(&row.fresh);
            if row.seen_at.is_empty() {
                return match on_since {
                    Some(words) => format!("{head} {shot} {words}{fresh}"),
                    None => format!("{head} {shot} new"),
                };
            }
            let shown = &row.seen_at[row.seen_at.len().saturating_sub(SEEN_MOST)..];
            let mut place = shown
                .iter()
                .map(|[from, to]| format!("{}-{} s", s1(*from), s1(*to)))
                .collect::<Vec<_>>()
                .join(", ");
            if row.seen_at.len() > SEEN_MOST {
                place.push_str(&format!(" and {} earlier", row.seen_at.len() - SEEN_MOST));
            }
            let what = if row.still {
                format!("shows again the still shown at {place}")
            } else if row.shared > 0.0 {
                format!(
                    "repeats {} s of file {}-{} s shown at {place}",
                    s1(row.shared),
                    s1(file[0]),
                    s1(file[1])
                )
            } else {
                format!(
                    "continues the file {} s from what played at {place}",
                    s1(row.near.unwrap_or(0.0))
                )
            };
            let since = on_since.map_or(String::new(), |words| format!(", {words}"));
            format!("{head} {shot} {what}{since}{fresh}")
        })
        .collect();
    for take in &facts.takes {
        lines.push(format!(
            "one take fills {}% of the edit: {} ({} s)",
            (take.share * 100.0 + 0.5).floor(),
            take.name.as_deref().unwrap_or("null"),
            s1(take.seconds)
        ));
    }
    lines
}

/// `tagWords`: "light 120, face, 30%", a scanned shot's tags, short.
fn tag_words(tags: &Value) -> String {
    let light = tags["light"]
        .as_f64()
        .map(|light| format!("light {}", num(light)));
    let face = tags["face"]
        .as_bool()
        .map(|face| if face { "face" } else { "no face" }.to_string());
    let size = tags["size"]
        .as_f64()
        .map(|size| format!("{}%", (size + 0.5).floor()));
    [light, face, size]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ")
}

/// The cue line's end naming the unused scanned shots that differ most, or "".
fn fresh_words(fresh: &[Value]) -> String {
    if fresh.is_empty() {
        return String::new();
    }
    let shots: Vec<String> = fresh
        .iter()
        .map(|entry| {
            let label = entry["label"].as_str().unwrap_or("");
            match tag_words(&entry["tags"]) {
                words if words.is_empty() => label.to_string(),
                words => format!("{label} ({words})"),
            }
        })
        .collect();
    format!(
        "; unused scanned shots that differ most: {}",
        shots.join(", ")
    )
}

/// `cueState`: what a cue row says about its shot, as `(key, words)`.
fn cue_state(row: &CueRow) -> (&'static str, String) {
    let shot = row.shot.as_deref().unwrap_or("null");
    if row.file.is_none() {
        let words = match &row.shot {
            None => "no footage".to_string(),
            Some(shot) => format!("{shot} with no footage"),
        };
        return ("drawn", words);
    }
    if !row.seen_at.is_empty() {
        let what = if row.still {
            "showing a still again"
        } else if row.shared > 0.0 {
            "repeating file time"
        } else {
            "continuing the file"
        };
        return ("seen", format!("{shot} {what}"));
    }
    if let Some(since) = row.since {
        return ("since", format!("{shot} on screen since {} s", s1(since)));
    }
    ("new", format!("{shot} new"))
}

/// `cueDisagreement`: one line when the saved board's cue rows and the built scene's say different
/// things about the same cue (matched by name, a length in brackets left out); `None` when they
/// agree or share no cue.
pub(crate) fn cue_disagreement(board: &CueFacts, scene: &CueFacts) -> Option<String> {
    let name_of = |row: &CueRow| {
        let mut out = String::new();
        let mut rest = row.kind.as_str();
        while let Some(open) = rest.find(" (") {
            match rest[open..].find(')') {
                Some(close) => {
                    out.push_str(&rest[..open]);
                    rest = &rest[open + close + 1..];
                }
                None => break,
            }
        }
        out.push_str(rest);
        out
    };
    let found: Vec<String> = scene
        .cues
        .iter()
        .filter_map(|built| {
            let name = name_of(built);
            let saved = board.cues.iter().find(|row| name_of(row) == name)?;
            let (was, now) = (cue_state(saved), cue_state(built));
            (was.0 != now.0).then(|| {
                format!(
                    "the {name}: the saved board has {} at {} s, the built scene has {} at {} s",
                    was.1,
                    s2(saved.at),
                    now.1,
                    s2(built.at)
                )
            })
        })
        .collect();
    if found.is_empty() {
        return None;
    }
    Some(format!(
        "the saved board and the built scene disagree on {}; compose {{from:\"board\"}} builds the scene from the board again",
        found[..found.len().min(3)].join("; ")
    ))
}

fn is_image(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        ".png", ".jpg", ".jpeg", ".webp", ".gif", ".heic", ".avif", ".bmp", ".tif", ".tiff",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
}

fn has_media(shot: &BoardShot) -> bool {
    !shot.media.is_empty() && shot.media != "none"
}

/// `boardSpans`: a board shot plays forward from its in-point at its speed; a picture is a still;
/// a shot built reversed in the scene is read on its layer's clock.
fn board_spans<'a>(
    shots: &'a [BoardShot],
    name_of: &dyn Fn(&str) -> String,
    tags_of: &dyn Fn(&str) -> Option<Value>,
    scene: &'a Scene,
) -> Vec<CueSpan<'a>> {
    shots
        .iter()
        .enumerate()
        .map(|(index, shot)| {
            let media = has_media(shot);
            let name = media.then(|| name_of(&shot.media));
            let in_point = match shot.in_point {
                BoardInPoint::Seconds(at) => Some(at),
                BoardInPoint::None(_) => None,
            };
            let still = media
                && (is_image(&shot.media)
                    || name.as_deref().is_some_and(is_image)
                    || in_point.is_none());
            let speed = shot.speed.filter(|s| s.is_finite()).unwrap_or(1.0);
            let built: Option<&'a Layer> = (media && !still)
                .then(|| {
                    let lower = format!("board-{}", shot.id.to_lowercase());
                    scene.layers.iter().find(|layer| {
                        layer.layer_type == LayerType::Video
                            && layer.src == shot.media
                            && layer.media_reverse == Some(true)
                            && (layer.name == format!("board-{}", shot.id) || layer.id == lower)
                    })
                })
                .flatten();
            let (cue, start) = (shot.cue, in_point.unwrap_or(0.0));
            let file_at: Box<dyn Fn(f64) -> f64 + 'a> = match built {
                Some(layer) => {
                    Box::new(move |time| kino_anim::playback::media_sound_time(layer, time))
                }
                None if still => Box::new(|_| 0.0),
                None => Box::new(move |time| start + (time - cue) * speed),
            };
            CueSpan {
                at: shot.cue,
                end: shot.cue + shot.dur,
                label: format!("shot {}", index + 1),
                name,
                file: media.then(|| shot.media.clone()),
                file_at,
                still,
                tags: media.then(|| tags_of(&shot.media)).flatten(),
            }
        })
        .collect()
}

/// `storyCues`: the payoff (`payoff_at`) and the board's longest footage shot, after `start`.
fn story_cues(
    shots: &[BoardShot],
    payoff_at: Option<f64>,
    start: f64,
    payoff_kind: &str,
) -> Vec<Cue> {
    let mut cues: Vec<Cue> = Vec::new();
    if let Some(at) = payoff_at.filter(|at| at.is_finite() && *at > start + EPS) {
        cues.push((at, payoff_kind.to_string()));
    }
    let best = shots
        .iter()
        .filter(|shot| has_media(shot) && shot.dur > 0.0)
        .fold(None::<&BoardShot>, |most, shot| match most {
            Some(most) if shot.dur <= most.dur + EPS => Some(most),
            _ => Some(shot),
        });
    let Some(longest) = best.filter(|shot| shot.cue > start + EPS) else {
        return cues;
    };
    if !cues
        .iter()
        .any(|cue| (cue.0 - longest.cue).abs() <= ON_CUE_SECONDS)
    {
        cues.push((longest.cue, format!("longest shot ({} s)", s1(longest.dur))));
    } else {
        cues[0].1 = format!("{payoff_kind}, the longest shot ({} s)", s1(longest.dur));
    }
    cues
}

/// The spine's payoff beat (the last timed one): `(from, to)`.
fn payoff_beat(spine: Option<&Value>) -> Option<(f64, f64)> {
    spine?
        .as_array()?
        .iter()
        .filter(|beat| beat["role"] == "payoff")
        .filter_map(|beat| Some((beat["from"].as_f64()?, beat["to"].as_f64()?)))
        .rfind(|(from, to)| to > from)
}

/// `shotRoles`' first payoff shot: the shots after the first inside the spine's payoff beat (the
/// middle in it, else the one holding its start), else the last shot of two or more.
fn payoff_index(shots: &[BoardShot], beat: Option<(f64, f64)>) -> Option<usize> {
    if let Some((from, to)) = beat {
        let timed: Vec<usize> = (1..shots.len())
            .filter(|&i| shots[i].cue.is_finite() && shots[i].dur > 0.0)
            .collect();
        let inside = timed.iter().copied().find(|&i| {
            let middle = shots[i].cue + shots[i].dur / 2.0;
            middle >= from && middle < to
        });
        let holder = || {
            timed
                .iter()
                .copied()
                .find(|&i| shots[i].cue <= from && shots[i].cue + shots[i].dur > from)
        };
        if let Some(index) = inside.or_else(holder) {
            return Some(index);
        }
    }
    (shots.len() > 1).then(|| shots.len() - 1)
}

/// `boardStoryCues`: the payoff (a shot with drop:true, else shotRoles' payoff) and the longest
/// footage shot; none on a board with no footage.
pub(crate) fn board_story_cues(board: &Board, spine: Option<&Value>, start: f64) -> Vec<Cue> {
    let shots = &board.shots;
    if !shots.iter().any(has_media) {
        return Vec::new();
    }
    if let Some(index) = shots.iter().position(|shot| shot.drop == Some(true)) {
        let kind = format!("payoff (shot {}, drop:true)", index + 1);
        return story_cues(shots, Some(shots[index].cue), start, &kind);
    }
    let beat = payoff_beat(spine);
    let payoff = payoff_index(shots, beat).map(|i| &shots[i]);
    let from_spine = matches!((beat, payoff), (Some((from, to)), Some(shot)) if shot.cue < to && shot.cue + shot.dur > from);
    let kind = if from_spine {
        "payoff beat"
    } else {
        "last shot"
    };
    story_cues(shots, payoff.map(|shot| shot.cue), start, kind)
}

// ---- the board's facts (board-pace.mjs boardPaceFacts) ------------------------------------------

/// What the board's pace lines read.
pub(crate) struct PaceInput<'a> {
    pub doc: &'a Document,
    /// The library's media folder (a layer's file is `<root>/<media id>`).
    pub media_root: &'a Path,
    /// Each measured reference's cut times and length.
    pub refs: Vec<(Vec<f64>, f64)>,
    /// A media src's file name.
    pub name_of: &'a dyn Fn(&str) -> String,
    /// The scan tags of the shot a found clip was imported from (`cueMediaFor`'s `tagsOf`).
    pub tags_of: &'a dyn Fn(&str) -> Option<Value>,
    /// The unused scanned shots, `[{label, tags}]` (`cueMediaFor`'s `pool`).
    pub pool: &'a [Value],
    /// The brief's story spine (`state.brief.style.spine`).
    pub spine: Option<&'a Value>,
}

fn file_of(layer: &Layer, media_root: &Path) -> Option<PathBuf> {
    kino_store::parse_media_source(&layer.src)
        .filter(|src| kino_store::is_valid_media_id(&src.id))
        .map(|src| media_root.join(&src.id))
}

/// The board's pace lines and its cue rows (`boardPaceLines`; the rows feed the bank lines).
pub(crate) fn board_pace_lines(input: &PaceInput<'_>) -> (Vec<String>, Option<CueFacts>) {
    let doc = input.doc;
    let Some(board) = doc.board.as_ref().filter(|b| !b.shots.is_empty()) else {
        return (Vec::new(), None);
    };
    let Some(scene) = doc.scenes.iter().find(|scene| !scene.is_component) else {
        return (Vec::new(), None);
    };
    let span = crate::board_op::board_span(doc, &board.music);
    let (start, end) = (span.start, span.end);
    let named = scene.layers.iter().find(|layer| layer.id == board.music);
    // With no music named, the cue lines read the scene's song: its first audio layer with a
    // saved shape (the board's music first).
    let (layer, shape) = match named {
        Some(layer) => (
            Some(layer),
            file_of(layer, input.media_root)
                .as_deref()
                .and_then(crate::timeline_ops::saved_song_shape),
        ),
        None => scene
            .layers
            .iter()
            .filter(|layer| layer.layer_type == LayerType::Audio)
            .find_map(|layer| {
                let shape = file_of(layer, input.media_root)
                    .as_deref()
                    .and_then(crate::timeline_ops::saved_song_shape)?;
                Some((Some(layer), Some(shape)))
            })
            .unwrap_or((None, None)),
    };
    let plays = match (layer, &shape) {
        (Some(layer), Some(_)) => song_plays(scene, &layer.src),
        _ => Vec::new(),
    };
    let windows: Vec<PlayWindow<'_>> = plays
        .iter()
        .map(|play| PlayWindow {
            from: play.from,
            to: play.to,
            full: crate::board_beats::full_of(scene, play),
            at: Box::new(move |time| play.at(time).unwrap_or(f64::NAN)),
        })
        .collect();
    let song = shape
        .as_ref()
        .filter(|_| !windows.is_empty())
        .and_then(|shape| song_sections_played(shape, &windows, &[], end, 1.0));
    let cues: Vec<Cue> = song
        .iter()
        .flat_map(|song| &song.sections)
        .filter(|s| s.starts && s.from > start + EPS && s.from < end - EPS)
        .map(|s| (s.from, s.kind.clone()))
        .collect();
    let story = board_story_cues(board, input.spine, start);
    let shows = (!cues.is_empty() || !story.is_empty()).then(|| {
        let spans = board_spans(&board.shots, input.name_of, input.tags_of, scene);
        cue_shows(&spans, &cues, &story, end - start, input.pool)
    });
    let cue_lines = shows.as_ref().map(cue_show_lines).unwrap_or_default();

    let analysis = named
        .and_then(|layer| file_of(layer, input.media_root))
        .and_then(|path| crate::timeline_ops::sidecar(&path, ".beats"));
    let medians: Vec<f64> = input
        .refs
        .iter()
        .filter_map(|(cuts, seconds)| crate::board_beats::ref_median(cuts, *seconds))
        .collect();
    let beats = crate::board_beats::beat_facts(
        scene,
        &board.music,
        shape.as_ref().filter(|_| named.is_some()),
        analysis.as_ref(),
        start,
        end,
        &medians,
    );
    let turn = beats.turn.as_ref().map(|t| t.0);
    let refs: Vec<PaceFacts> = input
        .refs
        .iter()
        .filter(|(_, seconds)| *seconds > 0.0)
        .map(|(cuts, seconds)| pace_facts(cuts, *seconds, None, 0.0))
        .collect();
    if turn.is_none() && refs.is_empty() {
        return (cue_lines, shows);
    }
    let cuts: Vec<f64> = board.shots.iter().skip(1).map(|shot| shot.cue).collect();
    let ours = pace_facts(&cuts, end, turn, start);
    let kind = beats.turn.as_ref().map_or("turn", |t| t.1.as_str());
    let mut lines = vec![pace_line(&ours, &refs, kind)];
    let why = if refs.is_empty() {
        "the section's range, no references"
    } else {
        "your references' median shot"
    };
    let shown = &beats.times[..beats.times.len().min(TIMES_SHOWN)];
    if let Some(line) =
        turn.and_then(|at| beat_line(at, beats.beats, beats.period, shown, why, kind))
    {
        lines.push(line);
    }
    lines.extend(cue_lines);
    (lines, shows)
}

// ---- the Move Bank's cue lines (engine/moveBank.js) ---------------------------------------------

/// The shipped Move Bank (`assets/move-bank.json`), kept while the file's size and modified time
/// stay the same (one entry).
type BankEntry = (PathBuf, u64, SystemTime, Arc<MoveBankCatalog>);
static BANK: Mutex<Option<BankEntry>> = Mutex::new(None);

fn move_bank(repo_root: &Path) -> Option<Arc<MoveBankCatalog>> {
    let path = repo_root.join("assets").join("move-bank.json");
    let meta = std::fs::metadata(&path).ok()?;
    let (size, modified) = (meta.len(), meta.modified().ok()?);
    let mut kept = BANK.lock().ok()?;
    if let Some((at, s, m, bank)) = kept.as_ref()
        && *at == path
        && *s == size
        && *m == modified
    {
        return Some(bank.clone());
    }
    let bank: MoveBankCatalog = serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
    let bank = Arc::new(bank);
    *kept = Some((path, size, modified, bank.clone()));
    Some(bank)
}

/// `bankSection`: a cue's kind as a bank section.
fn bank_section(kind: &str) -> Option<&'static str> {
    let lower = kind.to_lowercase();
    let word = lower.split(" (").next().unwrap_or("").trim();
    Some(match word {
        "open" | "intro" => "intro",
        "build" => "build",
        "drop" | "return" | "vocal-in" | "switch" | "verse" | "chorus" => "drop",
        "break" | "dropout" => "break",
        "outro" => "outro",
        _ => return None,
    })
}

fn near_sections(section: &str) -> &'static [&'static str] {
    match section {
        "intro" => &["build"],
        "build" => &["intro", "drop"],
        "drop" => &["build"],
        "break" => &["outro", "build"],
        "outro" => &["break"],
        _ => &[],
    }
}

/// `nearestMoves` for a cue of `section` on `beat`: at most 3, none whose main name is `used`, no
/// two with one main name, from different makers while there are enough.
fn nearest_moves<'a>(
    bank: &'a MoveBankCatalog,
    section: &str,
    beat: &str,
    used: &[String],
) -> Vec<&'a MoveEntry> {
    let near = near_sections(section);
    let keys: Vec<&str> = std::iter::once(section)
        .chain(near.iter().copied())
        .chain(std::iter::once(""))
        .collect();
    let mut ranked: Vec<(&MoveEntry, u32)> = keys
        .iter()
        .flat_map(|key| bank.moves.iter().filter(move |m| m.section == *key))
        .map(|m| {
            let mut score = if m.section == section {
                3
            } else if near.contains(&m.section.as_str()) {
                1
            } else {
                0
            };
            if m.beat == beat {
                score += 2;
            }
            (m, score)
        })
        .filter(|(m, score)| *score >= 2 && m.kino.first().is_none_or(|k| !used.contains(k)))
        .collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.id.cmp(&b.0.id)));
    let maker = |m: &MoveEntry| {
        bank.refs
            .get(&m.ref_id)
            .map_or(m.ref_id.clone(), |r| r.maker.clone())
    };
    let mut picks: Vec<&MoveEntry> = Vec::new();
    for strict in [true, false] {
        for (m, _) in &ranked {
            if picks.len() >= PICKS {
                break;
            }
            if picks
                .iter()
                .any(|p| std::ptr::eq(*p, *m) || p.kino.first() == m.kino.first())
            {
                continue;
            }
            if strict && picks.iter().any(|p| maker(p) == maker(m)) {
                continue;
            }
            picks.push(m);
        }
    }
    picks
}

fn bank_move_text(m: &MoveEntry, bank: &MoveBankCatalog) -> String {
    let maker = bank
        .refs
        .get(&m.ref_id)
        .map(|r| r.maker.as_str())
        .filter(|maker| !maker.is_empty())
        .map_or(String::new(), |maker| format!(", {maker}"));
    format!(
        "{}: {} (from {} @{}{maker})",
        m.kino.join(" + "),
        m.what,
        m.ref_id,
        num(round_to(m.at, 2))
    )
}

/// `madeNamesIn` of the main scene and the deck's used techniques (`editUses`), plain ones left out.
pub(crate) fn edit_uses(scene: Option<&Scene>, deck: Option<&Value>) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut add = |name: &str| {
        if !names.iter().any(|n| n == name) {
            names.push(name.to_string());
        }
    };
    for layer in scene.map(|s| s.layers.as_slice()).unwrap_or_default() {
        if let Some(name) = layer
            .move_ref
            .as_ref()
            .map(|m| m.name.as_str())
            .filter(|n| !n.is_empty())
        {
            add(name);
        }
        if layer
            .extra
            .get("cutoutOf")
            .is_some_and(|v| !v.is_null() && v != "")
        {
            add("cut_out");
        }
        for animation in &layer.animations {
            if let Animation::Effect(effect) = animation
                && !effect.effect.is_empty()
            {
                add(&effect.effect);
            }
            if matches!(animation.name(), "Line up" | "Sound up") {
                add("keep_line");
            }
        }
    }
    if scene.is_some_and(|s| s.finish.is_some()) {
        add("scene-background");
    }
    let tags = deck
        .and_then(|d| d["used"].as_array())
        .into_iter()
        .flatten();
    for tag in tags.filter_map(Value::as_str) {
        if !kino_quality::techniques::PLAIN_TAGS.contains(&tag) {
            add(tag);
        }
    }
    names
}

/// `bankCueLines`: the Move Bank's line for each song cue of the board (the drop first, two at
/// most), each cue's picks away from the moves the edit uses and from the cues before it. `most`
/// cues at most (`BANK_CUES` for the board); `drop_only` reads the drop alone (check's line).
pub(crate) fn bank_cue_lines(
    shows: Option<&CueFacts>,
    used: &[String],
    repo_root: Option<&Path>,
    most: usize,
    drop_only: bool,
) -> Vec<String> {
    let rows: Vec<(&CueRow, &str)> = shows
        .map(|s| s.cues.as_slice())
        .unwrap_or_default()
        .iter()
        .filter_map(|row| Some((row, bank_section(&row.kind)?)))
        .filter(|(_, section)| !drop_only || *section == "drop")
        .collect();
    if rows.is_empty() {
        return Vec::new();
    }
    let Some(bank) = repo_root.and_then(move_bank) else {
        return Vec::new();
    };
    let ordered = rows
        .iter()
        .filter(|(_, s)| *s == "drop")
        .chain(rows.iter().filter(|(_, s)| *s != "drop"))
        .take(most);
    let mut taken: Vec<String> = used.to_vec();
    let mut lines = Vec::new();
    for (row, section) in ordered {
        let beat = if *section == "drop" {
            "downbeat"
        } else {
            "phrase"
        };
        let picks = nearest_moves(&bank, section, beat, &taken);
        taken.extend(picks.iter().filter_map(|m| m.kino.first().cloned()));
        if picks.is_empty() {
            continue;
        }
        let texts: Vec<String> = picks.iter().map(|m| bank_move_text(m, &bank)).collect();
        lines.push(format!(
            "human moves for the {} at {} s: {}",
            row.kind,
            num(round_to(row.at, 1)),
            texts.join(" \u{b7} ")
        ));
    }
    lines
}

/// Each saved reference's measured cut times and length.
pub(crate) fn measured_refs(data_dir: &Path, saved: &[String]) -> Vec<(Vec<f64>, f64)> {
    saved
        .iter()
        .filter_map(|id| crate::references::read_record(data_dir, id))
        .filter_map(|record| Some((record.cuts?, record.duration)))
        .filter(|(_, seconds)| *seconds > 0.0)
        .collect()
}

/// A media src's name: the library file's name, else the last part of the src.
pub(crate) fn name_of(records: &[kino_store::MediaRecord], src: &str) -> String {
    let id = kino_ops::components::media_id_from_source(src);
    records
        .iter()
        .find(|r| {
            r.src.as_deref() == Some(src) || Some(r.id.as_str()) == id.as_deref() || r.id == src
        })
        .and_then(|r| r.name.clone())
        .unwrap_or_else(|| src.rsplit('/').next().unwrap_or(src).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn shot(id: &str, cue: f64, dur: f64, media: &str, at: Value) -> BoardShot {
        serde_json::from_value(json!({ "id": id, "cue": cue, "dur": dur, "pacing": "free",
            "media": media, "in": at, "crop": "whole", "subject": "none", "follow": "steady",
            "text": "none", "sound": "none", "why": "w" }))
        .expect("shot")
    }

    #[test]
    fn pace_and_beat_lines_read_as_the_original() {
        let ours = pace_facts(&[1.0, 2.0, 4.0, 5.0], 8.0, Some(4.0), 0.0);
        let refs = [pace_facts(&[0.5, 1.0], 2.0, None, 0.0)];
        assert_eq!(
            pace_line(&ours, &refs, "drop"),
            "pace: before the drop at 4.00 s 3 shots, median 1.00 s, 7.5 per 10 s; after, 2 shots, median 2.00 s, 5 per 10 s"
        );
        let flat = pace_facts(&[1.0, 2.0], 4.0, None, 0.0);
        assert_eq!(
            pace_line(&flat, &refs, "turn"),
            "pace: 3 shots, median 1.00 s, 7.5 per 10 s \u{b7} your 1 reference: median 0.50 s, 15.0 per 10 s"
        );
        assert_eq!(
            beat_line(
                4.0,
                2,
                0.5,
                &[4.1, 5.1],
                "the section's range, no references",
                "drop"
            )
            .as_deref(),
            Some(
                "the song's beats after the drop at 4.00 s, every 2 beats (1.000 s; the section's range, no references): 4.10, 5.10 \u{b7} board {snap:\"beats\"} puts the cuts after it there"
            )
        );
    }

    #[test]
    fn cue_rows_say_what_repeats_on_the_drop_and_the_story() {
        let mut scene = kino_schema::create_scene_with_id("s");
        scene.duration = 10.0;
        let shots = vec![
            shot("a", 0.0, 3.0, "/api/media/x.mp4", json!(1.0)),
            shot("b", 3.0, 2.0, "/api/media/y.mp4", json!(0.0)),
            shot("c", 5.0, 5.0, "/api/media/x.mp4", json!(2.0)),
        ];
        let name_of = |src: &str| src.rsplit('/').next().unwrap_or(src).to_string();
        let spans = board_spans(&shots, &name_of, &|_| None, &scene);
        let board: Board =
            serde_json::from_value(json!({ "rev": 1, "music": "none", "shots": [] }))
                .expect("board");
        let board = Board {
            shots: shots.clone(),
            ..board
        };
        let story = board_story_cues(&board, None, 0.0);
        assert_eq!(
            story,
            vec![(5.0, "last shot, the longest shot (5 s)".to_string())]
        );
        let facts = cue_shows(&spans, &[(5.0, "drop".into())], &story, 10.0, &[]);
        assert_eq!(
            cue_show_lines(&facts),
            vec![
                "on the drop and last shot, the longest shot (5 s) at 5.00 s: shot 3 (x.mp4) repeats 2 s of file 2-7 s shown at 0-3 s",
                "one take fills 80% of the edit: x.mp4 (8 s)",
            ]
        );
        assert_eq!(bank_section("drop and last shot"), None);
        assert_eq!(bank_section("Vocal-in (x)"), Some("drop"));
        // The built scene plays another file on the cue: one line names both (cueDisagreement).
        let mut built = shots.clone();
        built[2].media = "/api/media/z.mp4".to_string();
        let built_spans = board_spans(&built, &name_of, &|_| None, &scene);
        let built = cue_shows(&built_spans, &[(5.0, "drop".into())], &story, 10.0, &[]);
        assert_eq!(cue_disagreement(&facts, &facts), None);
        assert_eq!(
            cue_disagreement(&facts, &built).as_deref(),
            Some(
                "the saved board and the built scene disagree on the drop and last shot, the longest shot: the saved board has shot 3 repeating file time at 5.00 s, the built scene has shot 3 new at 5.00 s; compose {from:\"board\"} builds the scene from the board again"
            )
        );
        // The unused scanned shots end a cue line with their tags (tagWords).
        let fresh =
            json!({ "label": "gs shot 7", "tags": { "light": 128.0, "face": true, "size": 25.4 } });
        assert_eq!(
            fresh_words(&[fresh, json!({ "label": "gs shot 9", "tags": null })]),
            "; unused scanned shots that differ most: gs shot 7 (light 128, face, 25%), gs shot 9"
        );
    }
}
