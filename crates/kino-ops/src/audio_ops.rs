//! Audio, caption, beat, sequence, speech, B-roll, ducking, music-fit, sound-action, and song-move
//! operation dispatch (`engine/audioCaptionOperations.js` + `engine/songMoves.js songPieceOperations`).

use kino_audio_plan::{
    AddCaptionsOp, AddSequenceOp, AudioPlanError, CutSpeechOp, DefaultTextMeasurer, DetectBeatsOp,
    DuckAudioOp, FitMusicOp, KeepLineOp, PlaceBrollOp, PlaceSoundsOp, SetCuesOp, SongMoveOp,
    SyncClipsOp, TextMeasurer, TextMetrics, apply_add_captions, apply_add_sequence,
    apply_cut_speech, apply_detect_beats, apply_duck_audio, apply_fit_music, apply_keep_line,
    apply_place_broll, apply_place_sounds, apply_placeholder_lyrics, apply_set_cues,
    apply_song_move_operation, apply_sync_clips, is_move_layer, song_pieces,
};
use kino_schema::{Document, Layer, LayerType};
use kino_text::{FontRegistry, layout_text};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::OpsError;
use crate::helpers::schema_to_text_input;

/// All 12 audio/caption/sequence operation types (`AUDIO_CAPTION_OPERATIONS`).
pub const AUDIO_CAPTION_OPERATIONS: &[&str] = &[
    "set_cues",
    "add_captions",
    "detect_beats",
    "add_sequence",
    "cut_speech",
    "sync_clips",
    "duck_audio",
    "fit_music",
    "place_broll",
    "keep_line",
    "place_sounds",
    "song_move",
];

/// Returns `true` if `op_type` is one of the 12 audio/caption/sequence operations.
pub fn is_audio_caption_op(op_type: &str) -> bool {
    AUDIO_CAPTION_OPERATIONS.contains(&op_type)
}

const PIECE_OPS: &[&str] = &["update_layer", "add_animation", "delete_layer"];
const PIECE_PROPERTIES: &[&str] = &[
    "volume",
    "lowpass",
    "highpass",
    "name",
    "visible",
    "enabled",
    "locked",
    "mediaPitch",
];

/// Expand an operation targeting a split song layer to also reach its `fitMusic` pieces (and, on
/// `delete_layer`, its `song_move` layers) (`engine/songMoves.js songPieceOperations`).
pub fn song_piece_operations(document: &Document, given: &Value) -> Vec<Value> {
    let Some(obj) = given.as_object() else {
        return vec![given.clone()];
    };
    let Some(op_type) = obj.get("type").and_then(Value::as_str) else {
        return vec![given.clone()];
    };
    if !PIECE_OPS.contains(&op_type) {
        return vec![given.clone()];
    }
    let Some(layer_id) = obj.get("layerId").and_then(Value::as_str) else {
        return vec![given.clone()];
    };
    if op_type == "update_layer" {
        let props = obj.get("properties").and_then(Value::as_object);
        let all_piece_safe =
            props.is_none_or(|m| m.keys().all(|key| PIECE_PROPERTIES.contains(&key.as_str())));
        if !all_piece_safe {
            return vec![given.clone()];
        }
    }

    let scene_id = obj.get("sceneId").and_then(Value::as_str);
    let scene = scene_id
        .and_then(|sid| document.scenes.iter().find(|s| s.id == sid))
        .or_else(|| {
            document
                .scenes
                .iter()
                .find(|s| s.layers.iter().any(|l| l.id == layer_id))
        });
    let Some(scene) = scene else {
        return vec![given.clone()];
    };

    let pieces = song_pieces(scene, layer_id);
    let song = scene.layers.iter().find(|l| l.id == layer_id);
    let moves: Vec<&Layer> = if op_type == "delete_layer" {
        match song {
            Some(s)
                if s.layer_type == LayerType::Audio
                    && s.extra.get("fitMusic").and_then(Value::as_str).is_none()
                    && !is_move_layer(s) =>
            {
                scene
                    .layers
                    .iter()
                    .filter(|l| is_move_layer(l) && l.src == s.src)
                    .collect()
            }
            _ => Vec::new(),
        }
    } else {
        Vec::new()
    };

    if pieces.is_empty() && moves.is_empty() {
        return vec![given.clone()];
    }

    let mut expanded = Vec::with_capacity(1 + pieces.len() + moves.len());
    expanded.push(given.clone());
    for piece in pieces.into_iter().chain(moves) {
        let mut copy = obj.clone();
        copy.insert("layerId".to_string(), Value::String(piece.id.clone()));
        copy.remove("id");
        if let Some(anim) = copy.get_mut("animation").and_then(Value::as_object_mut) {
            anim.remove("id");
        }
        expanded.push(Value::Object(copy));
    }
    expanded
}

/// Bridges `kino_text::FontRegistry` into `kino_audio_plan::TextMeasurer`, falling back to
/// `DefaultTextMeasurer` when no font registry is supplied or a font cannot be shaped.
struct KinoTextMeasurer<'a> {
    fonts: Option<&'a FontRegistry>,
}

impl TextMeasurer for KinoTextMeasurer<'_> {
    fn measure(&self, layer: &Layer) -> TextMetrics {
        if let Some(reg) = self.fonts {
            let input = schema_to_text_input(layer);
            if let Ok(shaped) = layout_text(&input, reg) {
                return TextMetrics {
                    width: shaped.natural_width.ceil(),
                    height: shaped.natural_height.ceil(),
                    natural_height: shaped.natural_height,
                    line_count: shaped.lines.len().max(1),
                };
            }
        }
        DefaultTextMeasurer.measure(layer)
    }
}

fn map_audio_error(err: AudioPlanError) -> OpsError {
    match err {
        AudioPlanError::Schema(s) => OpsError::Schema(s),
        AudioPlanError::Plan(msg) => OpsError::Operation(msg),
    }
}

fn parse_op<T: DeserializeOwned>(op_type: &str, op: &Map<String, Value>) -> Result<T, OpsError> {
    serde_json::from_value(Value::Object(op.clone()))
        .map_err(|e| OpsError::Operation(format!("{op_type}: invalid operation fields: {e}")))
}

fn to_report<T: Serialize>(value: &T) -> Result<Option<Value>, OpsError> {
    serde_json::to_value(value)
        .map(Some)
        .map_err(|e| OpsError::Operation(format!("Failed to serialize operation report: {e}")))
}

/// Apply one of `AUDIO_CAPTION_OPERATIONS` to `document` in place, returning an optional report.
pub fn apply_audio_caption_operation(
    document: &mut Document,
    op_type: &str,
    op: &Map<String, Value>,
    fonts: Option<&FontRegistry>,
) -> Result<Option<Value>, OpsError> {
    let measurer = KinoTextMeasurer { fonts };
    match op_type {
        "set_cues" => {
            let parsed: SetCuesOp = parse_op(op_type, op)?;
            apply_set_cues(document, &parsed).map_err(map_audio_error)?;
            Ok(None)
        }
        "add_captions" => {
            let parsed: AddCaptionsOp = parse_op(op_type, op)?;
            if parsed.replace.as_deref() == Some("placeholders") {
                let receipt = apply_placeholder_lyrics(document, &parsed, &measurer)
                    .map_err(map_audio_error)?;
                to_report(&receipt)
            } else {
                let fps = document.fps.map(|f| f.as_f64()).unwrap_or(30.0);
                let report = apply_add_captions(document, &parsed, fps, None, &measurer)
                    .map_err(map_audio_error)?;
                to_report(&report)
            }
        }
        "detect_beats" => {
            let parsed: DetectBeatsOp = parse_op(op_type, op)?;
            let receipt = apply_detect_beats(document, &parsed).map_err(map_audio_error)?;
            to_report(&receipt)
        }
        "add_sequence" => {
            let parsed: AddSequenceOp = parse_op(op_type, op)?;
            let report = apply_add_sequence(document, &parsed).map_err(map_audio_error)?;
            to_report(&report)
        }
        "cut_speech" => {
            let parsed: CutSpeechOp = parse_op(op_type, op)?;
            let receipt = apply_cut_speech(document, &parsed).map_err(map_audio_error)?;
            to_report(&receipt)
        }
        "sync_clips" => {
            let parsed: SyncClipsOp = parse_op(op_type, op)?;
            let receipt = apply_sync_clips(document, &parsed).map_err(map_audio_error)?;
            to_report(&receipt)
        }
        "duck_audio" => {
            let mut normalized = op.clone();
            if let Some(Value::String(single)) = normalized.get("under").cloned() {
                normalized.insert(
                    "under".to_string(),
                    Value::Array(vec![Value::String(single)]),
                );
            }
            let parsed: DuckAudioOp = parse_op(op_type, &normalized)?;
            let receipt = apply_duck_audio(document, &parsed).map_err(map_audio_error)?;
            to_report(&receipt)
        }
        "fit_music" => {
            let parsed: FitMusicOp = parse_op(op_type, op)?;
            let receipt = apply_fit_music(document, &parsed).map_err(map_audio_error)?;
            to_report(&receipt)
        }
        "place_broll" => {
            let parsed: PlaceBrollOp = parse_op(op_type, op)?;
            let receipt = apply_place_broll(document, &parsed).map_err(map_audio_error)?;
            to_report(&receipt)
        }
        "keep_line" => {
            let mut parsed: KeepLineOp = parse_op(op_type, op)?;
            if op.get("duckId").is_some_and(Value::is_null)
                || op.get("duck").and_then(Value::as_bool) == Some(false)
            {
                parsed.duck_none = true;
            }
            let receipt = apply_keep_line(document, &parsed, &measurer).map_err(map_audio_error)?;
            to_report(&receipt)
        }
        "place_sounds" => {
            let parsed: PlaceSoundsOp = parse_op(op_type, op)?;
            let receipt = apply_place_sounds(document, &parsed).map_err(map_audio_error)?;
            to_report(&receipt)
        }
        "song_move" => {
            let mut normalized = op.clone();
            if normalized.get("move").and_then(Value::as_str) == Some("auto") {
                normalized.insert("auto".to_string(), Value::Bool(true));
            } else if normalized.get("move").and_then(Value::as_str).is_some()
                && !normalized.contains_key("moves")
            {
                let mut entry = Map::new();
                for key in ["move", "at", "beats", "slice", "snap", "why"] {
                    if let Some(v) = normalized.get(key) {
                        entry.insert(key.to_string(), v.clone());
                    }
                }
                normalized.insert(
                    "moves".to_string(),
                    Value::Array(vec![Value::Object(entry)]),
                );
            }
            if !normalized.contains_key("fps")
                && let Some(fps) = document.fps
            {
                normalized.insert("fps".to_string(), Value::from(fps.as_f64()));
            }
            let parsed: SongMoveOp = parse_op(op_type, &normalized)?;
            let receipt = apply_song_move_operation(document, &parsed).map_err(map_audio_error)?;
            to_report(&receipt)
        }
        _ => Err(OpsError::Operation(format!(
            "Unsupported editing operation: {op_type}"
        ))),
    }
}
