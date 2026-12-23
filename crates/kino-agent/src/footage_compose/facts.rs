//! What compose {footage} knows about the clips, the voice and the song: each measured once and
//! kept beside its file.

use super::*;

/// Moments closer than this are one marked moment (`SAME_MOMENT`).
const SAME_MOMENT: f64 = 0.02;
/// The most marked moments kept per file (`MAX_SUBJECT_BOXES`).
const MAX_SUBJECT_BOXES: usize = 600;

pub(super) struct Facts {
    pub(super) clips: Vec<Value>,
    pub(super) music: Value,
    pub(super) voice: Value,
    pub(super) notes: Vec<String>,
}

/// The words of a sound file: a kept transcript first (one heard with other names counts), else
/// heard now; a note and no words when it cannot be heard.
async fn words(
    file: &std::path::Path,
    notes: &mut Vec<String>,
    name: &str,
    doc: &Document,
    brief: Option<&Value>,
    src: &str,
) -> Value {
    let heard = match crate::transcripts::saved(file, doc, brief, src, true) {
        Some(kept) => Ok(kept),
        None => Box::pin(crate::transcripts::get(file, doc, brief, src)).await,
    };
    match heard {
        Ok(transcript) => serde_json::to_value(&transcript.words).unwrap_or(json!([])),
        Err(error) => {
            let first = error.split(". ").next().unwrap_or("").to_string();
            notes.push(format!("no words for {name}: {first}"));
            Value::Null
        }
    }
}

/// The beats (and with `shape` the song shape) of a sound file, measured off the async threads.
pub(super) async fn beats_of(file: PathBuf, shape: bool) -> Result<(Value, Option<Value>), String> {
    tokio::task::spawn_blocking(move || crate::audio_measure::measure(&file, shape))
        .await
        .map_err(|e| format!("the beat measure stopped: {e}"))?
        .map(|(beats, song)| (serde_json::to_value(&beats).unwrap_or(Value::Null), song))
}

pub(super) async fn footage_facts(
    svc: &crate::AgentService,
    doc: &Document,
    brief: Option<&Value>,
    input: &Map<String, Value>,
) -> Result<Facts, String> {
    let mut notes = Vec::new();
    let list: Vec<MediaRecord> = svc
        .media()
        .read_all_records()
        .unwrap_or_default()
        .into_iter()
        .filter(|r| ["video", "audio", "image"].contains(&kind_of(r)))
        .collect();
    let file_of = |record: &MediaRecord| -> Result<PathBuf, String> {
        let file = svc.media().media_path(&record.id);
        if file.is_file() {
            Ok(file)
        } else {
            Err(format!(
                "{} is not in kino's media folder; import it again.",
                record_name(record)
            ))
        }
    };
    let mut items = Vec::new();
    for entry in input
        .get("footage")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let media = entry.get("media").and_then(Value::as_str).unwrap_or("");
        items.push((entry, find(&list, media, "footage")?));
    }
    let sounds: Vec<&MediaRecord> = items
        .iter()
        .filter(|(_, r)| kind_of(r) == "audio")
        .map(|(_, r)| *r)
        .collect();
    let mut used = vec![false; sounds.len()];
    let pictures: Vec<_> = items
        .iter()
        .filter(|(_, r)| kind_of(r) != "audio")
        .collect();
    if pictures.is_empty() {
        return Err(
            "footage needs at least one video or picture; a sound alone goes in voice or music."
                .into(),
        );
    }
    let mut clips = Vec::new();
    for (index, (entry, record)) in pictures.iter().enumerate() {
        let file = file_of(record)?;
        let picture = kind_of(record) == "image";
        let duration = if picture {
            4.0
        } else {
            record_number(record, "duration")
        };
        if !picture && duration <= 0.0 {
            return Err(format!(
                "{} has no known length; import it again.",
                record_name(record)
            ));
        }
        let or = |v: f64, d: f64| if v > 0.0 { v } else { d };
        let width = or(record_number(record, "width"), 1920.0);
        let height = or(record_number(record, "height"), 1080.0);
        let start = entry.get("in").and_then(Value::as_f64).unwrap_or(0.0);
        let end = entry.get("out").and_then(Value::as_f64).unwrap_or(duration);
        let mut clip = json!({
            "key": format!("c{}", index + 1), "name": record_name(record), "mediaId": record.id,
            "src": record_src(record), "kind": if picture { "picture" } else { "camera" },
            "width": width, "height": height, "duration": duration,
            "in": start.min((duration - 1.0).max(0.0)), "out": end.min(duration),
            "shots": record.extra.get("shots").filter(|s| s.is_array()).cloned().unwrap_or(Value::Null),
            "words": null, "samples": null, "sound": null,
        });
        if !picture {
            let measured = Box::pin(crate::footage_measure::clip_footage(
                svc,
                record,
                &file,
                (width, height, duration),
            ))
            .await;
            match measured {
                Ok(measured) => {
                    clip["samples"] = measured.get("samples").cloned().unwrap_or(Value::Null);
                    // The saved subjects (faces, people and where the eye goes) only when saliency
                    // ran on the file; otherwise the clip stays unmeasured for subjects, never
                    // "nothing stands out".
                    clip["subjectSamples"] = saved_subjects(&file);
                    for key in ["events", "drawing", "rate"] {
                        clip[key] = measured.get(key).cloned().unwrap_or(Value::Null);
                    }
                }
                Err(error) => notes.push(format!(
                    "{} was not measured ({error}); framing and moments use the middle of the picture",
                    record_name(record)
                )),
            }
            // Its sound: its own track, or a sound file of the same length given in footage.
            let paired = sounds.iter().enumerate().position(|(i, s)| {
                !used[i] && (record_number(s, "duration") - duration).abs() <= 0.15
            });
            if let Some(i) = paired {
                used[i] = true;
            }
            let own = record.extra.get("hasAudio").and_then(Value::as_bool) == Some(true);
            let sound_record = if own {
                Some(*record)
            } else {
                paired.map(|i| sounds[i])
            };
            if let Some(sound_record) = sound_record {
                let sound_file = file_of(sound_record)?;
                let loud = Box::pin(crate::footage_measure::loudness(&sound_file))
                    .await
                    .ok()
                    .and_then(|l| l.get("loud").and_then(Value::as_f64));
                if let Some(loud) = loud.filter(|l| *l > -55.0) {
                    let src = record_src(sound_record);
                    let length = or(record_number(sound_record, "duration"), duration);
                    clip["sound"] = json!({ "src": src, "own": own, "duration": length,
                        "loud": loud, "name": record_name(sound_record) });
                    clip["words"] = Box::pin(words(
                        &sound_file,
                        &mut notes,
                        &record_name(sound_record),
                        doc,
                        brief,
                        &src,
                    ))
                    .await;
                }
                if let Some(i) = paired {
                    notes.push(format!(
                        "{} plays with {} (same length)",
                        record_name(sounds[i]),
                        record_name(record)
                    ));
                }
            }
        }
        clips.push(clip);
    }
    // The subjects marked on a clip's layers anywhere in the video (mark_subject) frame its shots.
    let marks = marked_subjects(doc);
    for clip in &mut clips {
        if let Some(list) = clip["src"].as_str().and_then(|src| marks.get(src)) {
            clip["subjects"] = Value::Array(list.clone());
        }
    }
    for (i, sound) in sounds.iter().enumerate() {
        if !used[i] {
            notes.push(format!("{} matched no clip's length, so it is not used; give it as voice (a voice-over) or music", record_name(sound)));
        }
    }
    let mut music = Value::Null;
    if let Some(reference) = input.get("music").and_then(Value::as_str) {
        let record = find(&list, reference, "music")?;
        let file = file_of(record)?;
        let analysis = match beats_of(file.clone(), false).await {
            Ok((beats, _)) => beats,
            Err(error) => {
                notes.push(format!(
                    "the music's beat could not be found ({error}); cuts follow the shots"
                ));
                Value::Null
            }
        };
        let loudness = Box::pin(crate::footage_measure::loudness(&file)).await?;
        let duration = Some(record_number(record, "duration"))
            .filter(|d| *d > 0.0)
            .or_else(|| analysis.get("duration").and_then(Value::as_f64))
            .unwrap_or(0.0);
        music = json!({ "src": record_src(record), "name": record_name(record), "duration": duration,
            "analysis": analysis, "loud": loudness.get("loud"), "curve": loudness.get("curve") });
        let bpm = analysis.get("bpm").and_then(Value::as_f64);
        if bpm.is_some() {
            match beats_of(file, true).await {
                Ok((_, Some(shape))) => {
                    music["shape"] = json!({
                        "sections": shape.get("sections").cloned().unwrap_or(json!([])),
                        "seams": shape.get("seams").cloned().unwrap_or(json!([])),
                    });
                }
                Ok((_, None)) => {}
                Err(error) => notes.push(format!(
                    "the music's sections could not be read ({error}); cuts follow the beat"
                )),
            }
        }
        if !analysis.is_null() && bpm.is_none() {
            notes.push(format!(
                "no steady beat in {}; cuts follow the shots",
                record_name(record)
            ));
        }
    }
    let voice = match input.get("voice").and_then(Value::as_str) {
        Some(name) => voice_facts(svc, doc, brief, name, &mut notes).await?,
        None => Value::Null,
    };
    Ok(Facts {
        clips,
        music,
        voice,
        notes,
    })
}

/// `peopleCache.savedSubjects(file)` as compose reads it: the samples of the people scan saved
/// beside the file (`<file>.subjects-v1`), only when saliency ran on it.
pub(crate) fn saved_subjects(file: &std::path::Path) -> Value {
    let mut path = file.as_os_str().to_owned();
    path.push(".subjects-v1");
    let Ok(text) = std::fs::read_to_string(path) else {
        return Value::Null;
    };
    let Ok(saved) = serde_json::from_str::<Value>(&text) else {
        return Value::Null;
    };
    let valid = saved.get("version").and_then(Value::as_f64) == Some(1.0)
        && saved.get("samples").is_some_and(Value::is_array);
    if valid && saved.get("saliency") == Some(&Value::Bool(true)) {
        saved["samples"].clone()
    } else {
        Value::Null
    }
}

/// `markedSubjects(document)`: the subject boxes marked on each file's video layers, by src.
fn marked_subjects(doc: &Document) -> HashMap<String, Vec<Value>> {
    let mut marks: HashMap<String, Vec<Value>> = HashMap::new();
    let at = |entry: &Value| entry.get("at").and_then(Value::as_f64).unwrap_or(f64::NAN);
    for layer in doc.scenes.iter().flat_map(|scene| &scene.layers) {
        let Some(set) = layer.extra.get("subjectBoxes") else {
            continue;
        };
        if layer.layer_type != kino_schema::LayerType::Video
            || set.get("src").and_then(Value::as_str) != Some(layer.src.as_str())
        {
            continue;
        }
        let list = marks.entry(layer.src.clone()).or_default();
        for entry in set
            .get("boxes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if !list
                .iter()
                .any(|kept| (at(kept) - at(entry)).abs() <= SAME_MOMENT)
            {
                list.push(entry.clone());
            }
        }
    }
    for list in marks.values_mut() {
        list.sort_by(|a, b| {
            at(a)
                .partial_cmp(&at(b))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        list.truncate(MAX_SUBJECT_BOXES);
    }
    marks
}

/// The voice-over `name`: its file, loudness and words.
async fn voice_facts(
    svc: &crate::AgentService,
    doc: &Document,
    brief: Option<&Value>,
    name: &str,
    notes: &mut Vec<String>,
) -> Result<Value, String> {
    let list: Vec<MediaRecord> = (svc.media().read_all_records().unwrap_or_default())
        .into_iter()
        .filter(|r| ["video", "audio"].contains(&kind_of(r)))
        .collect();
    let record = find(&list, name, "voice")?;
    let file = svc.media().media_path(&record.id);
    let name = record_name(record);
    if !file.is_file() {
        return Err(format!(
            "{name} is not in kino's media folder; import it again."
        ));
    }
    let loudness = Box::pin(crate::footage_measure::loudness(&file)).await?;
    let src = record_src(record);
    let words = Box::pin(words(&file, notes, &name, doc, brief, &src)).await;
    Ok(
        json!({ "src": src, "name": name, "duration": record_number(record, "duration"),
        "loud": loudness.get("loud"), "words": words }),
    )
}

/// The voice-over `name` as the compiler takes it.
pub(super) async fn voice_track(
    svc: &crate::AgentService,
    doc: &Document,
    brief: Option<&Value>,
    name: &str,
    notes: &mut Vec<String>,
) -> Result<kino_blocks::VoiceTrack, String> {
    let voice = voice_facts(svc, doc, brief, name, notes).await?;
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let duration_s = voice["duration"].as_f64().unwrap_or(0.0);
    if duration_s <= 0.0 {
        return Err(format!(
            "{} has no known length; import it again.",
            text(&voice["name"])
        ));
    }
    Ok(kino_blocks::VoiceTrack {
        src: text(&voice["src"]),
        name: text(&voice["name"]),
        duration_s,
        loud: voice["loud"].as_f64(),
        words: (voice["words"].as_array().into_iter().flatten())
            .filter(|word| word["unclear"] != true)
            .filter_map(|word| {
                Some(kino_blocks::SpokenWord {
                    text: text(&word["text"]),
                    start_s: word["start"].as_f64()?,
                    end_s: word["end"].as_f64()?,
                })
            })
            .collect(),
    })
}
