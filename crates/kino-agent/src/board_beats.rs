//! board {snap:"beats"}: the song's turn and the measured beat times after it
//! (`backend/agent/board-pace.mjs boardPaceFacts`), and the board's cuts after the turn moved onto
//! them (`engine/cutFacts.js cutsOnBeats`).
//!
//! The turn is the heaviest drop section start of the music layer's saved song shape (`.song`),
//! read through every piece of the scene that plays the file (`engine/footage/pace.js
//! songSections`), inside the board's span. The beat times run from the turn every 2 beats along
//! the measured grid of the file's saved `.beats`, to the board's end: the original takes the
//! number of beats from the project's measured references when it has some, and this app has no
//! measured references, so it is always the section's own range (2 beats a shot, as the original
//! does with no references).

use kino_audio_plan::music::{SongPlay, fade_length, song_plays};
use kino_schema::Scene;
use serde_json::{Value, json};

/// A shot lasts this many beats after the turn: the low end of a section's range at middle energy
/// (`sectionBeats(0.5)[0]`; the original reads no loudness curve here either).
pub(crate) const BEATS_A_SHOT: usize = 2;
/// One frame at 30 fps, the tolerance `cutsOnBeats` uses.
const FRAME: f64 = 1.0 / 30.0;

fn r3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

/// The song's turn and the beat times after it, in scene seconds.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct BeatFacts {
    pub turn: Option<(f64, String)>,
    pub times: Vec<f64>,
}

/// The file second at which a piece's fade in reaches full volume (`songPlay.js` `full`).
fn full_of(scene: &Scene, play: &SongPlay) -> f64 {
    let Some(range) = kino_anim::playback::media_playback_range(play.layer, scene.duration) else {
        return play.from;
    };
    let fade = if range.start > 1e-3 {
        fade_length(play.layer, range, 1)
    } else {
        0.0
    };
    if fade > 0.0 && play.end > play.start {
        play.to
            .min(play.from + fade * ((play.to - play.from) / (play.end - play.start)))
    } else {
        play.from
    }
}

/// The heaviest drop section start heard inside `start..end` (the first of equal weights).
fn turn_of(
    scene: &Scene,
    plays: &[SongPlay],
    shape: &Value,
    start: f64,
    end: f64,
) -> Option<(f64, String)> {
    let mut best: Option<(f64, f64)> = None;
    for part in shape["sections"].as_array().into_iter().flatten() {
        let (Some(at), Some("drop")) = (part["at"].as_f64(), part["kind"].as_str()) else {
            continue;
        };
        let weight = part["weight"].as_f64().unwrap_or(0.0);
        for play in plays {
            if !(at >= play.from - 1e-6 && at < play.to - 1e-6) {
                continue;
            }
            let Some(heard) = play.at(at.max(full_of(scene, play))).map(r3) else {
                continue;
            };
            if heard <= 0.0 || heard >= end || heard <= start {
                continue;
            }
            if best.is_none_or(|(_, w)| weight > w) {
                best = Some((heard, weight));
            }
        }
    }
    best.map(|(at, _)| (at, "drop".to_string()))
}

/// The least-squares beat grid of a saved `.beats` (`engine/footage/cuts.js beatGrid`):
/// (first, period) in file seconds, or `None` without a steady beat.
fn beat_grid(analysis: &Value) -> Option<(f64, f64)> {
    let beats: Vec<f64> = analysis["beats"]
        .as_array()?
        .iter()
        .filter_map(Value::as_f64)
        .collect();
    if beats.len() < 4 || analysis["period"].as_f64().is_none_or(|p| p <= 0.0) {
        return None;
    }
    let n = beats.len() as f64;
    let (mut sx, mut sy, mut sxy, mut sxx) = (0.0, 0.0, 0.0, 0.0);
    for (index, time) in beats.iter().enumerate() {
        let x = index as f64;
        sx += x;
        sy += time;
        sxy += x * time;
        sxx += x * x;
    }
    let period = (n * sxy - sx * sy) / (n * sxx - sx * sx);
    let first = (sy - period * sx) / n;
    (period.is_finite() && period > 0.0).then_some((first, period))
}

/// The turn and the beat times after it (`boardPaceFacts`), for the board's music layer
/// `music` of `scene`, its saved song shape and beats, inside the board's span `start..end`.
pub(crate) fn beat_facts(
    scene: &Scene,
    music: &str,
    shape: Option<&Value>,
    analysis: Option<&Value>,
    start: f64,
    end: f64,
) -> BeatFacts {
    let none = BeatFacts {
        turn: None,
        times: Vec::new(),
    };
    let Some(layer) = scene.layers.iter().find(|layer| layer.id == music) else {
        return none;
    };
    let Some(shape) = shape else {
        return none;
    };
    let plays = song_plays(scene, &layer.src);
    let Some(turn) = turn_of(scene, &plays, shape, start, end) else {
        return none;
    };
    let at = turn.0;
    // The beat times run along the piece that plays the turn at its own speed (a sped piece: none).
    let piece = plays.iter().find(|play| {
        at >= play.start - 1e-3
            && at < play.end - 1e-3
            && ((play.to - play.from) - (play.end - play.start)).abs() < 1e-3
    });
    let grid = analysis.and_then(beat_grid);
    let (Some(piece), Some((first, period))) = (piece, grid) else {
        return BeatFacts {
            turn: Some(turn),
            times: Vec::new(),
        };
    };
    let (offset, from, until) = (piece.from, piece.start, piece.end.min(end));
    let to_edit = |file: f64| file - offset + from;
    let index = ((at - from + offset - first) / period - 1e-6).ceil() as i64;
    let mut times = Vec::new();
    let mut step = index;
    loop {
        let time = r3(to_edit(first + step as f64 * period));
        if time >= until - 1e-3 {
            break;
        }
        times.push(time);
        step += BEATS_A_SHOT as i64;
    }
    BeatFacts {
        turn: Some(turn),
        times,
    }
}

/// A cut moved: (from, to); a cut kept because a shot would run past its clip file: (at, to).
pub(crate) struct OnBeats {
    pub shots: Vec<Value>,
    pub moved: Vec<(f64, f64)>,
    pub kept: Vec<(f64, f64)>,
}

/// The cuts at or after `turn` (less a frame) moved onto the nearest of `times` between the cut
/// before and the shot's end (`cutsOnBeats`). A shot with drop:true keeps its cut; `fits(shot,
/// dur)` says whether a shot can last `dur`.
pub(crate) fn cuts_on_beats(
    shots: &[Value],
    turn: f64,
    times: &[f64],
    fits: impl Fn(&Value, f64) -> bool,
) -> OnBeats {
    let mut out = shots.to_vec();
    let (mut moved, mut kept) = (Vec::new(), Vec::new());
    let num = |shot: &Value, key: &str| shot[key].as_f64().unwrap_or(0.0);
    for index in 1..out.len() {
        let cut = num(&out[index], "cue");
        if cut < turn - FRAME || out[index]["drop"] == json!(true) {
            continue;
        }
        let after = num(&out[index - 1], "cue");
        let until = cut + num(&out[index], "dur");
        let mut best: Option<f64> = None;
        for time in times.iter().copied() {
            if time > after + FRAME
                && time < until - FRAME
                && best.is_none_or(|b| (time - cut).abs() < (b - cut).abs())
            {
                best = Some(time);
            }
        }
        let Some(to) = best else {
            continue;
        };
        if (to - cut).abs() < 1e-4 {
            continue;
        }
        let (before, later) = (r3(to - after), r3(until - to));
        if !fits(&out[index - 1], before) || !fits(&out[index], later) {
            kept.push((cut, r3(to)));
            continue;
        }
        out[index - 1]["dur"] = json!(before);
        out[index]["dur"] = json!(later);
        out[index]["cue"] = json!(r3(to));
        moved.push((cut, r3(to)));
    }
    OnBeats {
        shots: out,
        moved,
        kept,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_after_the_drop_move_onto_every_other_beat() {
        let mut scene = kino_schema::create_scene_with_id("s");
        scene.duration = 12.0;
        let mut song = kino_schema::create_layer_with_id(kino_schema::LayerType::Audio, "song");
        song.src = "kino-media://a.wav".into();
        song.media_duration = 30.0;
        scene.layers.push(song);
        let shape = json!({ "version": 7, "sections": [
            { "at": 2.0, "kind": "verse", "weight": 0.4 },
            { "at": 4.0, "kind": "drop", "weight": 0.6 },
            { "at": 8.0, "kind": "drop", "weight": 0.9 },
        ] });
        let beats = json!({ "period": 0.5, "beats": (0..40).map(|i| 0.1 + i as f64 * 0.5).collect::<Vec<_>>() });
        let facts = beat_facts(&scene, "song", Some(&shape), Some(&beats), 0.0, 12.0);
        // The heavier drop is the turn; from it every 2 beats (1 s), to the board's end.
        assert_eq!(facts.turn, Some((8.0, "drop".into())));
        assert_eq!(facts.times, vec![8.1, 9.1, 10.1, 11.1]);
        let shots = vec![
            json!({ "id": "a", "cue": 0.0, "dur": 8.0 }),
            json!({ "id": "b", "cue": 8.0, "dur": 1.3 }),
            json!({ "id": "c", "cue": 9.3, "dur": 1.5, "drop": false }),
            json!({ "id": "d", "cue": 10.8, "dur": 1.2 }),
        ];
        let snapped = cuts_on_beats(&shots, 8.0, &facts.times, |_, _| true);
        assert_eq!(snapped.moved, vec![(8.0, 8.1), (9.3, 9.1), (10.8, 11.1)]);
        assert_eq!(snapped.shots[2]["dur"], json!(2.0));
        // A shot that cannot last longer keeps its cut, and says the beat it would have taken.
        let held = cuts_on_beats(&shots, 8.0, &facts.times, |shot, dur| {
            shot["id"] != "c" || dur <= 1.5
        });
        assert_eq!(held.kept, vec![(9.3, 9.1), (10.8, 11.1)]);
        assert_eq!(held.moved, vec![(8.0, 8.1)]);
        // No song shape: no turn, nothing to snap.
        assert_eq!(
            beat_facts(&scene, "song", None, Some(&beats), 0.0, 12.0).turn,
            None
        );
    }
}
