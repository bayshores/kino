//! On-demand audio measurement for `detect_beats` and `fit_music`: the layer's sound is
//! decoded once (mono, 22,050 Hz, first 10 minutes), its beats found (`kino_audio_plan::beats`)
//! and its shape measured (`kino_audio_plan::song_shape`), then cached beside the media file as
//! `<file>.beats` and `<file>.song`. A kept file counts while it is at least as new
//! as the media file and of the current version, so each file is measured once. An imported sound
//! is measured the same way in the background (`measure_later`), and the order's drafted spine
//! reads the kept files as the song's facts (`song_facts`), never measuring. What programs hear
//! (`<file>.music-v1`, `kino_audio::music`) is measured after them, or on first use.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use kino_audio::music::{MUSIC_VERSION, MusicCurves};
use kino_audio_plan::SongPart;
use kino_audio_plan::beats::{
    BEAT_ANALYSIS_VERSION, BarGrid, BeatAnalysis, SongSection, analyze_beats, bar_grid,
};
use kino_audio_plan::song_shape::{SONG_SHAPE_VERSION, song_shape};
use kino_schema::Document;
use kino_store::{is_valid_media_id, parse_media_source};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::AgentService;

const SAMPLE_RATE: u32 = 22_050;
/// Only the first 10 minutes are decoded.
const MAX_SECONDS: usize = 600;
const NOT_IN_LIBRARY: &str = "the layer's sound is not in kino's media library; import the file with project {action:\"import\", file} and use its src.";

/// The ops that need the layer's sound measured first.
pub(crate) fn needs_measuring(op_type: &str) -> bool {
    matches!(op_type, "detect_beats" | "fit_music")
}

/// The op with its measured fields put in (replacing any the caller sent): `analysis` for
/// detect_beats, and `partOnsets` when it names a `part`; `analysis` and `shape` for fit_music, with its payoff from a board shot with
/// drop:true or the brief's spine (and its turn from the spine) when the op gives none. Without a
/// layer or a sound the op goes on as sent, so the engine names the problem.
pub(crate) async fn prepare(
    svc: &AgentService,
    doc: &Document,
    op: &Value,
    style: Option<&Value>,
) -> Result<Value, String> {
    let mut op: Map<String, Value> = op.as_object().cloned().unwrap_or_default();
    let fit = op.get("type").and_then(Value::as_str) == Some("fit_music");
    op.remove("analysis");
    op.remove("partOnsets");
    if fit {
        op.remove("shape");
        op.remove("pinned");
    }
    let layer_id = op
        .get("layerId")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let layer = doc
        .scenes
        .iter()
        .flat_map(|scene| &scene.layers)
        .find(|layer| layer.id == layer_id);
    if let Some(layer) = layer.filter(|layer| !layer.src.is_empty()) {
        let id = parse_media_source(&layer.src)
            .map(|src| src.id)
            .filter(|id| is_valid_media_id(id))
            .ok_or_else(|| NOT_IN_LIBRARY.to_string())?;
        let file = svc.media().media_path(&id);
        if !file.is_file() {
            return Err(NOT_IN_LIBRARY.to_string());
        }
        // A part kino does not know goes on as sent, so the engine names the ones there are.
        let part = op.get("part").filter(|_| !fit);
        let part = part.and_then(|part| SongPart::deserialize(part).ok());
        let mut rough = None;
        if let Some(part) = part {
            let (parts, note) = crate::song_parts::get(svc, &file).await?;
            let (hits, _) = measured(parts.of(part), false).await?;
            let onsets = serde_json::to_value(hits.onsets).map_err(|e| e.to_string())?;
            op.insert("partOnsets".into(), onsets);
            rough = note;
        }
        let (mut analysis, shape) = measured(file, fit).await?;
        if let Some(rough) = rough {
            analysis.note = Some(match analysis.note {
                Some(note) => format!("{note}; {rough}"),
                None => rough,
            });
        }
        op.insert(
            "analysis".into(),
            serde_json::to_value(&analysis).map_err(|e| e.to_string())?,
        );
        if let Some(mut shape) = shape {
            // The file's length from importing it when shorter: FFmpeg also decodes an AAC file's
            // end padding, which would put the song's ending late.
            let length = svc
                .media()
                .read_record(&id)
                .ok()
                .flatten()
                .and_then(|record| record.extra.get("duration").and_then(Value::as_f64))
                .filter(|length| *length > 0.0);
            if let Some(length) = length
                && shape["seconds"]
                    .as_f64()
                    .is_none_or(|seconds| seconds > length)
            {
                shape["seconds"] = length.into();
            }
            op.insert("shape".into(), shape);
        }
    }
    if fit {
        cue_from_board_and_spine(&mut op, doc, &layer_id, style);
    }
    Ok(Value::Object(op))
}

/// fit_music's payoff from a board shot with drop:true (the first), else the spine's payoff beat;
/// its turn from the spine's turn beat, only before a pinned drop (`runFitMusic`).
fn cue_from_board_and_spine(
    op: &mut Map<String, Value>,
    doc: &Document,
    layer_id: &str,
    style: Option<&Value>,
) {
    let main = doc.scenes.iter().find(|scene| !scene.is_component);
    let in_main = main.is_some_and(|scene| scene.layers.iter().any(|layer| layer.id == layer_id));
    let mut pinned_at = None;
    if !op.contains_key("payoff")
        && in_main
        && let Some(board) = doc.board.as_ref()
        && let Some(index) = board.shots.iter().position(|shot| shot.drop == Some(true))
    {
        let cue = board.shots[index].cue;
        op.insert("payoff".into(), cue.into());
        op.insert(
            "pinned".into(),
            format!("shot {} (drop:true)", index + 1).into(),
        );
        pinned_at = Some(cue);
    }
    let spine = style
        .and_then(|style| style.get("spine"))
        .and_then(Value::as_array);
    let beat_of = |role: &str| {
        spine?
            .iter()
            .find(|beat| beat.get("role").and_then(Value::as_str) == Some(role))?
            .get("from")?
            .as_f64()
    };
    if !op.contains_key("payoff")
        && let Some(payoff) = beat_of("payoff")
    {
        op.insert("payoff".into(), payoff.into());
    }
    if !op.contains_key("turn")
        && let Some(turn) = beat_of("turn")
        && pinned_at.is_none_or(|payoff| turn < payoff)
    {
        op.insert("turn".into(), turn.into());
    }
}

/// [`measure`] away from the call's own thread.
async fn measured(file: PathBuf, shape: bool) -> Result<(BeatAnalysis, Option<Value>), String> {
    tokio::task::spawn_blocking(move || measure(&file, shape))
        .await
        .map_err(|error| format!("measuring the sound stopped: {error}"))?
}

/// The file's beats, and with `shape` its song shape: from the kept files when they count, else
/// measured from one decode and kept.
pub(crate) fn measure(file: &Path, shape: bool) -> Result<(BeatAnalysis, Option<Value>), String> {
    measure_with(file, |_| shape)
}

/// One file is measured at a time (the import's background measure and an op's), so a file is
/// never measured twice at once: the second finds the first's kept files.
static MEASURING: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn kept_beats(file: &Path) -> Option<BeatAnalysis> {
    let beats = kept(file, ".beats").filter(|beats| {
        beats["version"].as_u64() == Some(u64::from(BEAT_ANALYSIS_VERSION))
            && beats["beats"].is_array()
    })?;
    serde_json::from_value(beats).ok()
}

/// [`measure`] with the shape wanted for the beats found (`shape_for`).
pub(crate) fn measure_with(
    file: &Path,
    shape_for: impl Fn(&BeatAnalysis) -> bool,
) -> Result<(BeatAnalysis, Option<Value>), String> {
    let _one = MEASURING.lock().unwrap_or_else(|e| e.into_inner());
    let kept_beats = kept_beats(file);
    let wanted = kept_beats.as_ref().map(&shape_for);
    // A kept shape counts at this version once bars have been measured.
    let kept_shape = (wanted != Some(false))
        .then(|| kept(file, ".song"))
        .flatten()
        .filter(|song| {
            song["version"].as_u64() == Some(u64::from(SONG_SHAPE_VERSION))
                && song["sections"].is_array()
                && song.get("bars").is_some()
        });
    if let Some(beats) = kept_beats.as_ref()
        && (wanted == Some(false) || kept_shape.is_some())
    {
        return Ok((beats.clone(), kept_shape));
    }
    let samples = decode_mono(file)?;
    let rate = f64::from(SAMPLE_RATE);
    let beats = match kept_beats {
        Some(beats) => beats,
        None => {
            let beats = analyze_beats(&samples, rate);
            keep(
                file,
                ".beats",
                &serde_json::to_value(&beats).map_err(|e| e.to_string())?,
            );
            beats
        }
    };
    let song = match (shape_for(&beats), kept_shape) {
        (false, _) => None,
        (true, Some(song)) => Some(song),
        (true, None) => {
            let song = song_shape(&samples, rate, Some(&beats));
            keep(file, ".song", &song);
            Some(song)
        }
    };
    Ok((beats, song))
}

const MUSIC: &str = ".music-v1";
/// Files longer than this are heard by programs up to here only.
const MAX_MUSIC_SECONDS: usize = 3_600;

fn kept_music(file: &Path) -> Option<MusicCurves> {
    kept_as::<MusicCurves>(file, MUSIC).filter(|music| music.version == MUSIC_VERSION)
}

/// What programs hear in a file: kept beside it, else measured now. A file without sound has
/// empty curves.
pub(crate) fn music_of(file: &Path) -> Result<MusicCurves, String> {
    let _one = MEASURING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(kept) = kept_music(file) {
        return Ok(kept);
    }
    let rate = SAMPLE_RATE as usize;
    let mut samples = decode_whole(file, SAMPLE_RATE)?.unwrap_or_default();
    let whole = samples.len() <= MAX_MUSIC_SECONDS * rate;
    samples.truncate(MAX_MUSIC_SECONDS * rate);
    // The beats' onsets are the same ones, unless they stop at their 10 minutes.
    let onsets = kept_beats(file)
        .filter(|_| samples.len() <= MAX_SECONDS * rate)
        .map(|beats| beats.onsets);
    let curves = if samples.is_empty() {
        MusicCurves::none()
    } else {
        MusicCurves {
            whole,
            ..MusicCurves::measure(&samples, rate as f64, onsets.as_deref())
        }
    };
    keep(file, MUSIC, &curves);
    Ok(curves)
}

/// After a sound is imported: its beats, and with a tempo
/// its song shape, measured once on a background thread at utility priority (one file at a time)
/// and kept beside it, so detect_beats, fit_music and the drafted spine find them saved.
/// `KINO_PREPARE_IMPORTS=0` disables background import measurement.
pub(crate) fn measure_later(file: PathBuf) {
    if std::env::var("KINO_PREPARE_IMPORTS").is_ok_and(|value| value == "0") {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("kino-song-measure".to_string())
        .spawn(move || {
            crate::background::lower_thread_priority();
            let _ = measure_with(&file, |beats| beats.bpm.is_some_and(|bpm| bpm > 0.0));
            // What programs hear, last: the ops above never wait for it.
            let _ = music_of(&file);
        });
}

/// The measured song the drafted spine puts its payoff on.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SongFacts {
    pub sections: Vec<SongSection>,
    pub seconds: f64,
    pub whole: bool,
    pub grid: BarGrid,
}

/// Songs shorter than this are never the video's song (songTitleOf).
const SONG_SECONDS: f64 = 20.0;

/// The measured song this video is about: the soundtrack candidate the person named, else the
/// longest one, among this project's sounds of 20 s or more; with its grid and sections read from
/// the `.beats` and `.song` kept beside it. Never a new measure (the order reads it on most
/// calls). None when there is none, it is not measured yet, or it has no steady beat or no drop.
pub(crate) fn song_facts(
    svc: &AgentService,
    project_id: &str,
    state: &kino_store::AgentState,
) -> Option<SongFacts> {
    let candidates = state
        .extra
        .get("soundtrack")
        .and_then(|soundtrack| soundtrack["candidates"].as_array())?;
    let credit_id = |record: &kino_store::MediaRecord| {
        record
            .extra
            .get("credit")
            .and_then(|credit| credit["id"].as_str())
            .map(str::to_string)
    };
    let length = |record: &kino_store::MediaRecord| {
        record
            .extra
            .get("duration")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
    };
    let media = svc.media().read_all_records().ok()?;
    let mut songs: Vec<&kino_store::MediaRecord> = media
        .iter()
        .filter(|record| kino_store::media_allowed_in(record, project_id))
        .filter(|record| record.mime.as_deref().unwrap_or("").starts_with("audio/"))
        .filter(|record| length(record) >= SONG_SECONDS)
        .filter(|record| {
            credit_id(record).is_some_and(|id| candidates.iter().any(|entry| entry["id"] == id))
        })
        .collect();
    songs.sort_by(|a, b| length(b).total_cmp(&length(a)));
    let truthy = |value: &Value| !matches!(value, Value::Null | Value::Bool(false));
    let named = candidates
        .iter()
        .find(|entry| truthy(&entry["picked"]) && truthy(&entry["named"]));
    let item = named
        .and_then(|named| {
            songs
                .iter()
                .find(|song| credit_id(song).is_some_and(|id| named["id"] == id))
        })
        .or(songs.first())?;
    let file = svc.media().media_path(&item.id);
    let analysis = crate::timeline_ops::sidecar(&file, ".beats")
        .filter(|beats| {
            beats["version"].as_u64() == Some(u64::from(BEAT_ANALYSIS_VERSION))
                && beats["beats"].is_array()
        })
        .and_then(|beats| serde_json::from_value::<BeatAnalysis>(beats).ok())?;
    let shape = crate::timeline_ops::saved_song_shape(&file)?;
    let sections: Vec<SongSection> = serde_json::from_value(shape["sections"].clone()).ok()?;
    if !sections.iter().any(|part| part.kind == "drop") {
        return None;
    }
    let grid = bar_grid(&analysis, &sections)?;
    Some(SongFacts {
        seconds: shape["seconds"].as_f64().unwrap_or(analysis.duration),
        whole: shape["whole"] != Value::Bool(false),
        sections,
        grid,
    })
}

fn decode_mono(file: &Path) -> Result<Vec<f32>, String> {
    decode_mono_at(file, SAMPLE_RATE)
}

/// The media library file a layer plays, when it is in the library.
pub(crate) fn library_file(svc: &AgentService, layer: &kino_schema::Layer) -> Option<PathBuf> {
    let id = parse_media_source(&layer.src)
        .map(|src| src.id)
        .filter(|id| is_valid_media_id(id))?;
    Some(svc.media().media_path(&id)).filter(|file| file.is_file())
}

/// The library file a layer plays, or the refusal that says to import it (`mediaFileOf`).
pub(crate) fn library_file_or_refuse(
    svc: &AgentService,
    layer: &kino_schema::Layer,
) -> Result<PathBuf, String> {
    library_file(svc, layer).ok_or_else(|| NOT_IN_LIBRARY.to_string())
}

/// The sound at `rate` mixed to mono as FFmpeg's `-ac 1` does (each of two channels at about
/// 71%), the first 10 minutes.
pub(crate) fn decode_mono_at(file: &Path, rate: u32) -> Result<Vec<f32>, String> {
    let mut samples = decode_whole(file, rate)?.unwrap_or_default();
    samples.truncate(MAX_SECONDS * rate as usize);
    if samples.is_empty() {
        return Err("The file has no sound.".into());
    }
    Ok(samples)
}

/// All of the file's sound in mono, or `None` when it has none.
fn decode_whole(file: &Path, rate: u32) -> Result<Option<Vec<f32>>, String> {
    let decoded = kino_audio::decode_media_sound(file, rate)
        .map_err(|error| format!("kino could not decode the sound: {error}"))?;
    Ok(decoded.map(|sound| {
        if sound.source_channels == 1 {
            sound.left
        } else {
            sound
                .left
                .iter()
                .zip(&sound.right)
                .map(|(l, r)| (l + r) * std::f32::consts::FRAC_1_SQRT_2)
                .collect()
        }
    }))
}

pub(crate) fn sidecar(file: &Path, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{}{suffix}", file.display()))
}

/// A kept measurement beside the file, when it is at least as new as the file.
pub(crate) fn kept(file: &Path, suffix: &str) -> Option<Value> {
    kept_as(file, suffix)
}

fn kept_as<T: DeserializeOwned>(file: &Path, suffix: &str) -> Option<T> {
    let path = sidecar(file, suffix);
    let modified = |path: &Path| {
        std::fs::metadata(path)
            .and_then(|meta| meta.modified())
            .ok()
    };
    if modified(&path)? < modified(file)? {
        return None;
    }
    serde_json::from_slice(&std::fs::read(&path).ok()?).ok()
}

/// Keep a measurement beside the file, readable only by this user, in whatever folder that is. A
/// file that cannot be written is measured again next time.
pub(crate) fn keep(file: &Path, suffix: &str, value: &impl Serialize) {
    if let Ok(bytes) = serde_json::to_vec(value) {
        let path = sidecar(file, suffix);
        let _ =
            kino_store::atomic::write_atomic_shared(&path, kino_store::atomic::FILE_MODE, |out| {
                out.write_all(&bytes)
            });
    }
}

#[cfg(test)]
mod call_tests;
