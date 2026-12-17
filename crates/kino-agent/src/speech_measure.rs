//! What the speech and mix ops need measured before they run (`service-edit-ops.mjs`
//! runWithTranscript, runSyncClips): the voice's word transcript (`crate::transcripts`) for
//! cut_speech, add_captions {speechId}, keep_line and place_broll; the kept transcripts of the
//! voices duck_audio dips under; each sound layer's loudness over time (`<file>.lufs`); keep_line's
//! beats; place_broll's shots from importing; sync_clips' match of the two clips' sound curves
//! (`<file>.sync`); and place_sounds' waveform peaks (`<file>.peaks`). Each is put in as the original puts it, replacing anything the caller sent;
//! each measurement is kept beside the media file and made once.

use std::collections::HashSet;
use std::path::Path;

use base64::Engine as _;
use kino_audio_plan::beats::BeatAnalysis;
use kino_audio_plan::sync::{
    MatchOptions, SYNC_FALLBACK, SYNC_RATE, SYNC_SAMPLE_RATE, SYNC_VERSION, current_lag,
    match_envelopes, sync_envelopes,
};
use kino_schema::{Document, Layer, LayerType};
use serde_json::{Map, Value, json};

use crate::AgentService;
use crate::audio_measure::{decode_mono_at, keep, kept, library_file, library_file_or_refuse};

/// The loudness curve's version and step (`loudness-curve.mjs`).
const LOUDNESS_CURVE_VERSION: u64 = 1;
const LOUDNESS_RATE: u32 = 48_000;
/// A sync curve value is kept as one byte, in steps of 1/8 (`clip-sync.mjs` STEPS).
const SYNC_STEPS: f32 = 8.0;

/// The ops measured here before they run.
pub(crate) fn needs_measuring(op: &Value) -> bool {
    match op.get("type").and_then(Value::as_str).unwrap_or("") {
        "cut_speech" | "duck_audio" | "place_broll" | "keep_line" | "sync_clips" => true,
        "add_captions" => op.get("speechId").is_some_and(|v| !v.is_null()),
        "place_sounds" => {
            crate::place_sounds::needs_resolving(op)
                || op
                    .get("sounds")
                    .and_then(Value::as_array)
                    .is_some_and(|sounds| !sounds.is_empty())
        }
        _ => false,
    }
}

/// place_sounds lines each sound's loudest moment up with its mark, read from the file's waveform
/// peaks (`soundOf`): each library sound gets its peaks, made once per call when none are kept,
/// replacing any the caller sent. A sound outside the library is left as sent.
async fn sound_peaks_of(svc: &AgentService, op: &mut Map<String, Value>) {
    let Some(sounds) = op.get_mut("sounds").and_then(Value::as_array_mut) else {
        return;
    };
    let mut sources: Vec<String> = Vec::new();
    for sound in sounds.iter() {
        if let Some(src) = sound.get("src").and_then(Value::as_str)
            && !sources.iter().any(|seen| seen == src)
        {
            sources.push(src.to_string());
        }
    }
    let media = std::sync::Arc::clone(svc.media());
    let measured: Vec<(String, Option<Option<Value>>)> = tokio::task::spawn_blocking(move || {
        sources
            .into_iter()
            .map(|src| {
                let peaks = crate::audio_peaks::library_peaks(&media, &src).map(|peaks| {
                    peaks
                        .available
                        .then(|| serde_json::to_value(peaks.to_plan_peaks()).ok())
                        .flatten()
                });
                (src, peaks)
            })
            .collect()
    })
    .await
    .unwrap_or_default();
    for sound in sounds.iter_mut().filter_map(Value::as_object_mut) {
        let src = sound.get("src").and_then(Value::as_str).unwrap_or_default();
        let Some((_, Some(peaks))) = measured.iter().find(|(seen, _)| seen == src) else {
            continue;
        };
        match peaks {
            Some(peaks) => sound.insert("peaks".into(), peaks.clone()),
            None => sound.remove("peaks"),
        };
    }
}

fn layer_in<'a>(doc: &'a Document, id: &str) -> Option<&'a Layer> {
    doc.scenes
        .iter()
        .flat_map(|scene| &scene.layers)
        .find(|layer| layer.id == id)
}

fn is_sound_layer(layer: &Layer) -> bool {
    !layer.src.is_empty() && matches!(layer.layer_type, LayerType::Audio | LayerType::Video)
}

fn ids_of(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// Whether `family` is a face this app can draw (`briefPicks` has): one of its bundled faces, a
/// font file in the media library or a kept face of kino's font catalog; else a family of that
/// catalog, whose face at `weight` (nearest, normal) is fetched now as the original's face-at-call
/// load does. A face that cannot be fetched (offline, a failed download) is not had.
async fn face_had(svc: &AgentService, family: &str, weight: Option<f64>) -> bool {
    let mut fonts = kino_text::FontRegistry::with_bundled();
    crate::stage_media::StageMedia::new(svc.media())
        .register_families(&mut fonts, std::iter::once(family.to_string()).collect());
    let here = fonts.entries().iter().any(|entry| {
        std::iter::once(&entry.family)
            .chain(&entry.aliases)
            .any(|name| name.eq_ignore_ascii_case(family))
    });
    if here {
        return true;
    }
    let Ok(Some(listed)) = crate::font_catalog::find_family(svc, family).await else {
        return false;
    };
    let Some((weight, style)) =
        crate::font_catalog::nearest(&listed, weight.unwrap_or(400.0), "normal")
    else {
        return false;
    };
    crate::font_catalog::ensure_faces(
        &svc.config().data_dir,
        &listed,
        weight,
        &style,
        "",
        crate::font_catalog::downloads_on(svc),
    )
    .await
    .is_ok()
}

/// add_captions {speechId} with no fontFamily, in a look drawn in Inter or Montserrat (or no
/// look), takes the brief's caption face (`runWithTranscript`, `briefPicks` subtitle): the style
/// bible's caption font when it is here (or in kino's font catalog, fetched now), else kino's
/// caption face for the brief's kind of edit. fontWeight is set only when the op has none.
/// Returns the receipt's note.
pub(crate) async fn caption_face(
    svc: &AgentService,
    doc: &Document,
    op: &mut Map<String, Value>,
    brief: Option<&Value>,
) -> Option<String> {
    if op.get("type").and_then(Value::as_str) != Some("add_captions")
        || op.contains_key("fontFamily")
    {
        return None;
    }
    let look_family = op
        .get("look")
        .and_then(Value::as_str)
        .and_then(kino_audio_plan::captions::caption_look_spec)
        .map_or("Inter", |spec| spec.font_family);
    if !["inter", "montserrat"].contains(&look_family.to_ascii_lowercase().as_str()) {
        return None;
    }
    let brief = brief.filter(|brief| !brief.is_null())?;
    let saved = &brief["style"]["fonts"]["caption"];
    let saved_family = saved["family"].as_str().filter(|family| !family.is_empty());
    let saved_weight = match &saved["weight"] {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
    .filter(|w| *w != 0.0 && w.is_finite());
    let saved_had = match saved_family {
        Some(family) => face_had(svc, family, saved_weight).await,
        None => false,
    };
    let (family, weight, from) = if let Some(family) = saved_family.filter(|_| saved_had) {
        (
            family.to_string(),
            saved_weight,
            format!("the style bible's caption font {family}"),
        )
    } else {
        let kind = kino_blocks::edit_kind(&crate::direction_lock::brief_words(brief))?;
        let (entry, pair) = kino_blocks::kind_faces(kind, &doc.id)?;
        let face = pair.caption;
        if !face_had(svc, face.family, Some(f64::from(face.weight))).await {
            return None;
        }
        (
            face.family.to_string(),
            Some(f64::from(face.weight)),
            format!(
                "{} {}, kino's caption face for {} ({})",
                face.family, face.weight, entry.about, pair.why
            ),
        )
    };
    op.insert("fontFamily".into(), json!(family));
    if !op.contains_key("fontWeight")
        && let Some(weight) = weight
    {
        let number = if weight.fract() == 0.0 {
            json!(weight as i64)
        } else {
            json!(weight)
        };
        op.insert("fontWeight".into(), number);
    }
    Some(format!(
        "add_captions face from {from}; fontFamily changes it"
    ))
}

/// The op with what it needs measured put in. A layer or sound that is missing leaves the op as
/// sent, so the engine names the problem; a voice whisper cannot hear refuses with whisper's words.
pub(crate) async fn prepare(
    svc: &AgentService,
    doc: &Document,
    op: &Value,
    brief: Option<&Value>,
) -> Result<Value, String> {
    let mut op: Map<String, Value> = op.as_object().cloned().unwrap_or_default();
    let op_type = op
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if op_type == "sync_clips" {
        Box::pin(sync_match(svc, doc, &mut op)).await?;
        return Ok(Value::Object(op));
    }
    if op_type == "place_sounds" {
        // The agent's form (`at`) is resolved into sounds, beds and levels as the original does.
        if crate::place_sounds::needs_resolving(&Value::Object(op.clone())) {
            return Box::pin(crate::place_sounds::resolve(svc, doc, &op, brief)).await;
        }
        Box::pin(sound_peaks_of(svc, &mut op)).await;
        return Ok(Value::Object(op));
    }
    op.remove("transcript");
    op.remove("lyrics");
    let str_of = |op: &Map<String, Value>, key: &str| {
        op.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    if op_type == "duck_audio" {
        let under = ids_of(op.get("under"));
        op.insert("speech".into(), saved_speech_of(svc, doc, brief, &under));
        let mut measured = under.clone();
        if !op.contains_key("to") {
            measured.insert(0, str_of(&op, "layerId"));
        }
        op.insert(
            "levels".into(),
            Box::pin(levels_of(svc, doc, &measured)).await,
        );
    }
    let layer_id = match op_type.as_str() {
        "cut_speech" | "keep_line" => str_of(&op, "layerId"),
        "add_captions" | "place_broll" => str_of(&op, "speechId"),
        _ => String::new(),
    };
    if op_type == "keep_line" {
        for key in ["levels", "beats", "events", "eventsWhy"] {
            op.remove(key);
        }
        let owner = layer_in(doc, &layer_id);
        let duck_id = str_of(&op, "duckId");
        let scene = doc
            .scenes
            .iter()
            .find(|scene| scene.layers.iter().any(|l| l.id == layer_id));
        let sound: Vec<&Layer> = scene
            .map(|scene| {
                scene
                    .layers
                    .iter()
                    .filter(|l| {
                        !l.src.is_empty()
                            && (l.layer_type == LayerType::Audio
                                || (l.layer_type == LayerType::Video
                                    && (l.id == duck_id || owner.is_some_and(|o| o.src == l.src))))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let ids: Vec<String> = sound.iter().map(|l| l.id.clone()).collect();
        op.insert("levels".into(), Box::pin(levels_of(svc, doc, &ids)).await);
        let mut beats = Map::new();
        for layer in sound.iter().filter(|l| l.layer_type == LayerType::Audio) {
            let saved = library_file(svc, layer)
                .and_then(|file| std::fs::read(crate::audio_measure::sidecar(&file, ".beats")).ok())
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .filter(|v| serde_json::from_value::<BeatAnalysis>(v.clone()).is_ok());
            if let Some(saved) = saved {
                beats.insert(layer.id.clone(), saved);
            }
        }
        op.insert("beats".into(), Value::Object(beats));
        if op.get("sound").is_some_and(|v| !v.is_null())
            && let Some(owner) = owner.filter(|o| !o.src.is_empty())
        {
            // The clip's classified sounds, listed down to SOUND_LISTED (`clipSounds`).
            let file = library_file_or_refuse(svc, owner)?;
            let found = Box::pin(crate::clip_sounds::clip_sounds(
                &file,
                svc.config().repo_root.clone(),
                kino_audio_plan::speech::SOUND_LISTED,
            ))
            .await;
            match found {
                Ok(found) => op.insert("events".into(), json!(found.events)),
                Err(why) => op.insert("eventsWhy".into(), why.into()),
            };
        }
    }
    if op_type == "place_broll" {
        let mut shots = Map::new();
        for id in ids_of(op.get("layerIds")) {
            let Some(clip) = layer_in(doc, &id)
                .filter(|l| l.layer_type == LayerType::Video && !l.src.is_empty())
            else {
                continue;
            };
            if let Some(found) = file_shots(svc, clip) {
                shots.insert(id, found);
            }
        }
        op.insert("shots".into(), Value::Object(shots));
    }
    let layer = layer_in(doc, &layer_id).filter(|l| is_sound_layer(l));
    let words_optional = op_type == "keep_line" && !op.contains_key("line");
    let skip_words = words_optional
        && (op.contains_key("text")
            || op.get("subtitle") == Some(&Value::Bool(false))
            || op.get("sound").is_some_and(|v| !v.is_null()));
    if let Some(layer) = layer
        && !skip_words
    {
        let file = library_file_or_refuse(svc, layer)?;
        // add_captions {replace}: a found song's synced lyrics (LRCLIB, kept beside the file) are
        // its words, whole lines with their start times; whisper on the mixed song is the fallback
        // (offline, no lyrics).
        if op_type == "add_captions"
            && op.contains_key("replace")
            && let Some(lyrics) = Box::pin(crate::lyrics_lookup::lyrics_of(svc, &file)).await
        {
            op.insert("lyrics".into(), lyrics);
            return Ok(Value::Object(op));
        }
        // keep_line, and add_captions {replace}, read the transcript the agent was shown, also one
        // heard before the brief's names changed, instead of hearing the clip again.
        let shown = (op_type == "keep_line"
            || (op_type == "add_captions" && op.contains_key("replace")))
        .then(|| crate::transcripts::saved(&file, doc, brief, &layer.src, true))
        .flatten();
        let heard = match shown {
            Some(transcript) => Ok(transcript),
            None => Box::pin(crate::transcripts::get(&file, doc, brief, &layer.src)).await,
        };
        match heard {
            Ok(transcript) => {
                op.insert(
                    "transcript".into(),
                    serde_json::to_value(&transcript).map_err(|e| e.to_string())?,
                );
            }
            Err(error) if !words_optional => return Err(error),
            Err(_) => {}
        }
    }
    Ok(Value::Object(op))
}

/// The shots found in a clip's file when it was imported (`fileShots`), as {start, end}.
fn file_shots(svc: &AgentService, clip: &Layer) -> Option<Value> {
    let id = kino_store::parse_media_source(&clip.src)?.id;
    let record = svc.media().read_record(&id).ok().flatten()?;
    let shots = record.extra.get("shots")?.as_array()?;
    let spans: Vec<Value> = shots
        .iter()
        .filter_map(|s| Some(json!({ "start": s["start"].as_f64()?, "end": s["end"].as_f64()? })))
        .collect();
    Some(Value::Array(spans))
}

/// duck_audio's voices (`savedSpeechOf`): the kept transcript of each under layer that is not a
/// song, by layer id. Nothing is heard here.
fn saved_speech_of(
    svc: &AgentService,
    doc: &Document,
    brief: Option<&Value>,
    under: &[String],
) -> Value {
    let mut speech = Map::new();
    for id in under {
        let Some(layer) = layer_in(doc, id).filter(|l| is_sound_layer(l)) else {
            continue;
        };
        let Some(file) = library_file(svc, layer) else {
            continue;
        };
        if crate::timeline_ops::music_beats(&file).is_some() {
            continue;
        }
        if let Some(transcript) = crate::transcripts::saved(&file, doc, brief, &layer.src, false)
            && let Ok(value) = serde_json::to_value(&transcript)
        {
            speech.insert(id.clone(), value);
        }
    }
    Value::Object(speech)
}

/// Each named sound layer's loudness curve, by layer id (`levelsOf`); a layer that cannot be
/// measured is left out (the op then uses its default depth).
pub(crate) async fn levels_of(svc: &AgentService, doc: &Document, ids: &[String]) -> Value {
    let mut levels = Map::new();
    let mut seen = HashSet::new();
    for id in ids {
        if !seen.insert(id.as_str()) {
            continue;
        }
        let Some(file) = layer_in(doc, id)
            .filter(|l| is_sound_layer(l))
            .and_then(|l| library_file(svc, l))
        else {
            continue;
        };
        let curve = tokio::task::spawn_blocking(move || loudness_curve(&file)).await;
        if let Ok(Ok(curve)) = curve {
            levels.insert(
                id.clone(),
                json!({ "step": curve["step"], "momentary": curve["momentary"] }),
            );
        }
    }
    Value::Object(levels)
}

/// The file's momentary loudness every 0.1 s (`loudness-curve.mjs`): from `<file>.lufs` when kept,
/// else measured from one decode and kept, the same JSON `{version, step, duration, momentary}`.
pub(crate) fn loudness_curve(file: &Path) -> Result<Value, String> {
    if let Some(saved) = kept_loudness_curve(file) {
        return Ok(saved);
    }
    let sound = kino_audio::decode_media_sound(file, LOUDNESS_RATE)
        .map_err(|error| format!("kino could not decode the sound: {error}"))?
        .ok_or_else(|| "The file has no sound.".to_string())?;
    let report = kino_audio::analyze_loudness(&sound).map_err(|e| e.to_string())?;
    let curve = loudness_json(
        &report
            .curve
            .iter()
            .map(|p| p.momentary_lufs)
            .collect::<Vec<_>>(),
    );
    keep(file, ".lufs", &curve);
    Ok(curve)
}

/// The kept `<file>.lufs` curve when valid, never measuring (`loudnessCurves.saved`).
pub(crate) fn kept_loudness_curve(file: &Path) -> Option<Value> {
    kept(file, ".lufs").filter(|c| {
        c["version"].as_u64() == Some(LOUDNESS_CURVE_VERSION)
            && c["momentary"].is_array()
            && c["step"].as_f64().is_some_and(|s| s > 0.0)
    })
}

/// The kept curve from the meter's points: ebur128 stamps each 0.1 s block with the 400 ms window
/// that ends where the block ends, so the original's value at index i is the meter's at i + 1.
pub(crate) fn loudness_json(points: &[Option<f64>]) -> Value {
    let round1 = |v: f64| (v * 10.0).round() / 10.0;
    let momentary: Vec<Value> = points
        .iter()
        .skip(1)
        .map(|m| match m {
            Some(v) if v.is_finite() && *v > -70.0 => json!(round1(*v)),
            _ => Value::Null,
        })
        .collect();
    json!({
        "version": LOUDNESS_CURVE_VERSION,
        "step": 0.1,
        "duration": round1(momentary.len() as f64 * 0.1),
        "momentary": momentary,
    })
}

/// sync_clips without `at`: the match of the two clips' sound curves put in as `match`
/// (`runSyncClips`). search: only offsets within that many seconds of how the clips line up now.
async fn sync_match(
    svc: &AgentService,
    doc: &Document,
    op: &mut Map<String, Value>,
) -> Result<(), String> {
    op.remove("match");
    if op.get("at").is_some_and(|v| !v.is_null()) {
        return Ok(());
    }
    let id = |key: &str| op.get(key).and_then(Value::as_str).unwrap_or_default();
    let Some(scene) = doc.scenes.iter().find(|s| s.id == id("sceneId")) else {
        return Ok(());
    };
    let find = |key: &str| scene.layers.iter().find(|l| l.id == id(key));
    let (Some(layer), Some(to)) = (find("layerId"), find("toId")) else {
        return Ok(());
    };
    if layer.id == to.id || !is_sound_layer(layer) || !is_sound_layer(to) {
        return Ok(());
    }
    let mut curves = Vec::new();
    for item in [layer, to] {
        let file = library_file_or_refuse(svc, item)?;
        let made = tokio::task::spawn_blocking(move || sync_curves(&file))
            .await
            .map_err(|error| format!("measuring the sound stopped: {error}"))?;
        match made {
            Ok(curve) => curves.push(curve),
            Err(error) if error.to_lowercase().contains("no sound") => {
                return Err(format!(
                    "sync_clips: \"{}\" has no sound track, so the clips cannot be matched by sound. {SYNC_FALLBACK}",
                    item.name
                ));
            }
            Err(error) => return Err(error),
        }
    }
    let options = match op.get("search").and_then(Value::as_f64) {
        Some(search) => MatchOptions {
            search,
            around: current_lag(layer, to),
            rate: SYNC_RATE,
        },
        None => MatchOptions::default(),
    };
    let found = match_envelopes(&curves[0], &curves[1], options);
    op.insert(
        "match".into(),
        serde_json::to_value(found).map_err(|e| e.to_string())?,
    );
    Ok(())
}

/// The file's sync curves (`clip-sync.mjs`): from `<file>.sync` when kept, else made from one
/// 16 kHz decode and kept as bytes, and used as kept so every answer is the same.
fn sync_curves(file: &Path) -> Result<Vec<Vec<f32>>, String> {
    if let Some(curves) = kept(file, ".sync").and_then(|saved| curves_from_json(&saved)) {
        return Ok(curves);
    }
    let samples = decode_mono_at(file, SYNC_SAMPLE_RATE as u32)?;
    if samples.len() < SYNC_SAMPLE_RATE {
        return Err("The file has no sound.".into());
    }
    let envelopes = sync_envelopes(&samples, SYNC_SAMPLE_RATE).map_err(|e| e.to_string())?;
    let saved = curves_to_json(&envelopes);
    keep(file, ".sync", &saved);
    curves_from_json(&saved).ok_or_else(|| "the sound curves could not be kept".to_string())
}

/// `{version, rate, bands, frames, data}`: each value one signed byte in base64 (`envelopesToJson`).
fn curves_to_json(envelopes: &[Vec<f32>]) -> Value {
    let frames = envelopes.first().map_or(0, Vec::len);
    let mut bytes = Vec::with_capacity(envelopes.len() * frames);
    for envelope in envelopes {
        for i in 0..frames {
            let value = envelope.get(i).copied().unwrap_or(0.0);
            bytes.push((value * SYNC_STEPS).round().clamp(-127.0, 127.0) as i8 as u8);
        }
    }
    json!({
        "version": SYNC_VERSION,
        "rate": SYNC_RATE,
        "bands": envelopes.len(),
        "frames": frames,
        "data": base64::engine::general_purpose::STANDARD.encode(bytes),
    })
}

/// The curves back from a kept value, or `None` for another version (`envelopesFromJson`).
fn curves_from_json(saved: &Value) -> Option<Vec<Vec<f32>>> {
    if saved["version"].as_u64() != Some(u64::from(SYNC_VERSION))
        || saved["rate"].as_u64() != Some(SYNC_RATE as u64)
    {
        return None;
    }
    let raw = base64::engine::general_purpose::STANDARD
        .decode(saved["data"].as_str()?)
        .ok()?;
    let bands = saved["bands"].as_u64().filter(|b| *b > 0)? as usize;
    let frames = saved["frames"].as_u64()? as usize;
    if raw.len() != bands * frames {
        return None;
    }
    Some(
        (0..bands)
            .map(|band| {
                raw[band * frames..(band + 1) * frames]
                    .iter()
                    .map(|b| f32::from(*b as i8) / SYNC_STEPS)
                    .collect()
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loudness_curve_is_kept_as_the_original_reads_ebur128() {
        let curve = loudness_json(&[Some(-30.0), Some(-20.04), None, Some(-80.0)]);
        assert_eq!(curve["momentary"], json!([-20.0, null, null]));
        assert_eq!(
            (curve["version"].as_u64(), curve["duration"].as_f64()),
            (Some(1), Some(0.3))
        );
    }

    #[test]
    fn sync_curves_round_trip_as_bytes() {
        let saved = curves_to_json(&[vec![0.5, -1.25, 20.0], vec![0.0, 1.0, -0.125]]);
        assert_eq!(
            (saved["bands"].as_u64(), saved["frames"].as_u64()),
            (Some(2), Some(3))
        );
        let back = curves_from_json(&saved).unwrap();
        assert_eq!(back, vec![vec![0.5, -1.25, 15.875], vec![0.0, 1.0, -0.125]]);
        assert!(curves_from_json(&json!({"version": 9})).is_none());
    }
}
