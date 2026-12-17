//! Song to footage, as the original's needs.mjs and service-soundtrack.mjs `songNeeds`: how many
//! shots the video's song asks for, and what each part of it should show. The drop cuts every 2
//! beats on high-motion shots; builds and the parts in between (verses, where the lyrics sit) every
//! 4 beats on calm shots of the characters; an intro, a break or an outro every 8. The scan answer
//! says the count and asks for 1.5 times as many shots, so the edit can choose.

use std::collections::HashSet;
use std::path::PathBuf;

use serde_json::{Map, Value, json};

use crate::AgentService;
use crate::footage_finder::{number, one_line, text_of};

/// Beats between cuts in each kind of song part ("verse": a stretch no section names).
fn beats_per_cut(kind: &str) -> Option<f64> {
    match kind {
        "drop" => Some(2.0),
        "build" | "verse" => Some(4.0),
        "intro" | "break" | "outro" => Some(8.0),
        _ => None,
    }
}

/// How many more shots to import than the song needs, so the edit has a choice.
const IMPORT_SHARE: f64 = 1.5;
/// Visual words added to `want` for each kind of part: motion for the drop, calm faces elsewhere.
const FAST_WORDS: &str = "fast action, motion, impact";
const CALM_WORDS: &str = "close-up face, calm, still";

fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

/// One part of the song the video plays.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Part {
    pub kind: String,
    pub from: f64,
    pub to: f64,
    pub shots: usize,
}

/// The shots a song needs (`shotsNeeded`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Need {
    pub bpm: f64,
    pub shots: usize,
    pub import: usize,
    pub parts: Vec<Part>,
}

/// `songParts`: the song's parts between `from` and `to` (seconds of the song file). A part runs
/// from its section to the next one; the stretch before the first named section is a verse.
fn song_parts(sections: &[Value], from: f64, to: f64) -> Vec<(String, f64, f64)> {
    let mut marks: Vec<(f64, String)> = sections
        .iter()
        .filter_map(|s| Some((s.get("at")?.as_f64()?, text_of(s.get("kind")))))
        .filter(|(at, _)| at.is_finite())
        .collect();
    marks.sort_by(|a, b| a.0.total_cmp(&b.0));
    marks.push((f64::INFINITY, String::new()));
    let (mut parts, mut kind, mut at) = (Vec::new(), "verse".to_string(), 0.0_f64);
    for (mark_at, mark_kind) in marks {
        let start = at.max(from);
        let end = mark_at.min(to);
        if end - start > 0.05 {
            parts.push((kind.clone(), round1(start), round1(end)));
        }
        kind = if beats_per_cut(&mark_kind).is_some() {
            mark_kind
        } else {
            "verse".into()
        };
        at = mark_at;
        if at >= to {
            break;
        }
    }
    parts
}

/// `shotsNeeded`: none without a tempo between 40 and 240 bpm or an empty stretch.
pub(crate) fn shots_needed(bpm: f64, sections: &[Value], from: f64, to: f64) -> Option<Need> {
    if !((40.0..=240.0).contains(&bpm) && to > from) {
        return None;
    }
    let parts: Vec<Part> = song_parts(sections, from, to)
        .into_iter()
        .map(|(kind, from, to)| {
            let every = beats_per_cut(&kind).unwrap_or(4.0);
            let beats = (to - from) * bpm / 60.0;
            Part {
                shots: ((beats / every).round() as usize).max(1),
                kind,
                from,
                to,
            }
        })
        .collect();
    let shots = parts.iter().map(|p| p.shots).sum::<usize>();
    Some(Need {
        bpm: bpm.round(),
        shots,
        import: (shots as f64 * IMPORT_SHARE).ceil() as usize,
        parts,
    })
}

/// `wantBySection`: the agent's words plus high-motion words for the drop and calm character
/// words for builds and lyric parts, for the kinds in `parts`.
fn want_by_section(want: &str, parts: &[Part]) -> Value {
    let base = one_line(want);
    let words = |extra: &str| {
        if base.is_empty() {
            extra.to_string()
        } else {
            format!("{base}, {extra}")
        }
    };
    let mut out = Map::new();
    for part in parts {
        if !out.contains_key(&part.kind) {
            let extra = if part.kind == "drop" {
                FAST_WORDS
            } else {
                CALM_WORDS
            };
            out.insert(part.kind.clone(), json!(words(extra)));
        }
    }
    Value::Object(out)
}

/// The scan answer's `data.song`.
pub(crate) fn song_data(need: &Need, want: &str) -> Value {
    json!({
        "bpm": need.bpm, "shots": need.shots, "import": need.import,
        "parts": need.parts.iter().map(|p| json!({ "kind": p.kind, "from": p.from, "to": p.to,
            "shots": p.shots })).collect::<Vec<_>>(),
        "want": want_by_section(want, &need.parts),
    })
}

/// `needLine`: "The song (N bpm) needs about N shots: ... Import 1.5x: about M."
pub(crate) fn need_line(need: &Need) -> String {
    if need.shots == 0 {
        return String::new();
    }
    let drop: usize = need
        .parts
        .iter()
        .filter(|p| p.kind == "drop")
        .map(|p| p.shots)
        .sum();
    let calm = need.shots - drop;
    let split = if drop > 0 && calm > 0 {
        format!(
            ": {drop} on the drop (a cut every 2 beats, high motion), {calm} on builds and lyrics (every 4 to 8 beats, calm faces)"
        )
    } else if drop > 0 {
        " (a cut every 2 beats, high motion)".into()
    } else {
        " (a cut every 4 to 8 beats, calm faces)".into()
    };
    format!(
        "The song ({} bpm) needs about {} shot{}{split}. Import {IMPORT_SHARE}x: about {}.",
        need.bpm,
        need.shots,
        if need.shots == 1 { "" } else { "s" },
        need.import
    )
}

/// A file's tempo, sections and length from its saved `.beats` (a steady beat) and `.song`.
fn measured(file: &std::path::Path) -> Option<(f64, Vec<Value>, Option<f64>)> {
    let beats = crate::timeline_ops::sidecar(file, ".beats")?;
    let bpm = number(beats.get("bpm")).filter(|b| *b > 0.0)?;
    if number(beats.get("confidence")).unwrap_or(1.0) < crate::loudness::SONG_CONFIDENCE {
        return None;
    }
    let shape = crate::timeline_ops::saved_song_shape(file)?;
    let sections = shape["sections"].as_array().cloned().unwrap_or_default();
    Some((bpm, sections, number(shape.get("seconds"))))
}

/// `songNeeds`: the first audio layer of the video scene that plays like music and whose saved
/// beats are a song's, over each stretch it plays; else the longest credited song of 20 s or more
/// imported for this project (not a library sound effect), the whole song. Only saved `.beats` and
/// `.song` files are read, never a decode. None without a measured song.
pub(crate) async fn song_needs(svc: &AgentService, project_id: &str) -> Option<Need> {
    let entry = svc
        .store()
        .get_project_readonly(project_id)
        .await
        .ok()
        .flatten()?;
    let doc = &entry.document;
    let mut tried: HashSet<PathBuf> = HashSet::new();
    if let Some(scene) = crate::check_facts::video_scene(doc) {
        for layer in &scene.layers {
            if !kino_audio_plan::common::is_music_layer(layer, scene, None, false) {
                continue;
            }
            let Some(file) = crate::audio_measure::library_file(svc, layer) else {
                continue;
            };
            tried.insert(file.clone());
            let Some((bpm, sections, seconds)) = measured(&file) else {
                continue;
            };
            let plays = kino_audio_plan::music::song_plays(scene, &layer.src);
            let needs: Vec<Need> = if plays.is_empty() {
                shots_needed(bpm, &sections, 0.0, seconds.unwrap_or(f64::NAN))
                    .into_iter()
                    .collect()
            } else {
                plays
                    .iter()
                    .filter_map(|play| shots_needed(bpm, &sections, play.from, play.to))
                    .collect()
            };
            if needs.len() < 2 {
                return needs.into_iter().next();
            }
            return Some(Need {
                bpm: needs[0].bpm,
                shots: needs.iter().map(|n| n.shots).sum(),
                import: needs.iter().map(|n| n.import).sum(),
                parts: needs.into_iter().flat_map(|n| n.parts).collect(),
            });
        }
    }
    let mut songs: Vec<(f64, PathBuf)> = svc
        .media()
        .read_all_records()
        .unwrap_or_default()
        .into_iter()
        .filter(|item| {
            kino_store::media_allowed_in(item, project_id)
                && item.mime.as_deref().unwrap_or("").starts_with("audio/")
                && item
                    .extra
                    .get("credit")
                    .is_some_and(|c| !c.is_null() && c != &json!(false))
                && !text_of(item.extra.get("credit").and_then(|c| c.get("id"))).starts_with("sfx:")
        })
        .filter_map(|item| {
            let duration = number(item.extra.get("duration")).filter(|d| *d >= 20.0)?;
            let id = item
                .src
                .as_deref()
                .and_then(|src| kino_store::parse_media_source(src).map(|s| s.id))
                .unwrap_or_else(|| item.id.clone());
            let file = svc.media().media_path(&id);
            file.is_file().then_some((duration, file))
        })
        .collect();
    songs.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (_, file) in songs {
        if tried.contains(&file) {
            continue;
        }
        if let Some((bpm, sections, seconds)) = measured(&file) {
            return shots_needed(bpm, &sections, 0.0, seconds.unwrap_or(f64::NAN));
        }
    }
    None
}
