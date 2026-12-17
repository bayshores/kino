//! The measuring detect_beats and fit_music need before they run (`service-edit-ops.mjs`
//! runDetectBeats, runFitMusic): the layer's sound is decoded once (mono, 22,050 Hz, the first
//! 10 minutes), its beats found (`kino_audio_plan::beats`) and its shape measured
//! (`kino_audio_plan::song_shape`), each kept beside the media file as the original keeps them:
//! `<file>.beats` and `<file>.song`, the same JSON. A kept file counts while it is at least as new
//! as the media file and of the current version, so each file is measured once.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use kino_audio_plan::beats::{BEAT_ANALYSIS_VERSION, BeatAnalysis, analyze_beats};
use kino_audio_plan::song_shape::{SONG_SHAPE_VERSION, song_shape};
use kino_schema::Document;
use kino_store::{is_valid_media_id, parse_media_source};
use serde_json::{Map, Value};

use crate::AgentService;

const SAMPLE_RATE: u32 = 22_050;
/// Only the first 10 minutes are decoded (`audio-analysis.mjs` MAX_TIME).
const MAX_SECONDS: usize = 600;
const NOT_IN_LIBRARY: &str = "the layer's sound is not in kino's media library; import the file with project {action:\"import\", file} and use its src.";

/// The ops that need the layer's sound measured first.
pub(crate) fn needs_measuring(op_type: &str) -> bool {
    matches!(op_type, "detect_beats" | "fit_music")
}

/// The op with its measured fields put in (replacing any the caller sent): `analysis` for
/// detect_beats; `analysis` and `shape` for fit_music, with its payoff from a board shot with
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
        let (analysis, shape) = tokio::task::spawn_blocking(move || measure(&file, fit))
            .await
            .map_err(|error| format!("measuring the sound stopped: {error}"))??;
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

/// The file's beats, and with `shape` its song shape: from the kept files when they count, else
/// measured from one decode and kept.
pub(crate) fn measure(file: &Path, shape: bool) -> Result<(BeatAnalysis, Option<Value>), String> {
    let kept_beats = kept(file, ".beats")
        .filter(|beats| {
            beats["version"].as_u64() == Some(u64::from(BEAT_ANALYSIS_VERSION))
                && beats["beats"].is_array()
        })
        .and_then(|beats| serde_json::from_value::<BeatAnalysis>(beats).ok());
    // A kept shape counts at this version, with bars measured (`song-shape.mjs` get with beats).
    let kept_shape = shape.then(|| kept(file, ".song")).flatten().filter(|song| {
        song["version"].as_u64() == Some(u64::from(SONG_SHAPE_VERSION))
            && song["sections"].is_array()
            && song.get("bars").is_some()
    });
    if let Some(beats) = kept_beats.as_ref()
        && (!shape || kept_shape.is_some())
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
    let song = match (shape, kept_shape) {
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
    let sound = kino_audio::decode_media_sound(file, rate)
        .map_err(|error| format!("kino could not decode the sound: {error}"))?
        .ok_or_else(|| "The file has no sound.".to_string())?;
    let mut samples: Vec<f32> = if sound.source_channels == 1 {
        sound.left
    } else {
        sound
            .left
            .iter()
            .zip(&sound.right)
            .map(|(l, r)| (l + r) * std::f32::consts::FRAC_1_SQRT_2)
            .collect()
    };
    samples.truncate(MAX_SECONDS * rate as usize);
    if samples.is_empty() {
        return Err("The file has no sound.".into());
    }
    Ok(samples)
}

pub(crate) fn sidecar(file: &Path, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{}{suffix}", file.display()))
}

/// A kept measurement beside the file, when it is at least as new as the file.
pub(crate) fn kept(file: &Path, suffix: &str) -> Option<Value> {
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

/// Keep a measurement beside the file: written whole to a temporary file, then renamed, readable
/// only by this user. A file that cannot be written is measured again next time.
pub(crate) fn keep(file: &Path, suffix: &str, value: &Value) {
    let path = sidecar(file, suffix);
    let temp = sidecar(file, &format!("{suffix}.{}.tmp", uuid::Uuid::new_v4()));
    let written = (|| -> std::io::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut out = options.open(&temp)?;
        out.write_all(&serde_json::to_vec(value).map_err(std::io::Error::other)?)?;
        out.sync_all()?;
        std::fs::rename(&temp, &path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
}
