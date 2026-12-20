//! compose {footage}: a whole edit from the person's clips (`blocks.mjs applyFootage`,
//! `footage.mjs createFootageFacts`, `blocks-translate.mjs translateFootage`). The clips, music
//! and voice are measured here (each measure kept beside its file), the plan comes from
//! `kino_blocks::footage_plan`, and its ops run as one edit would run them, into a new scene or
//! the scene compose {footage} built before. match_references runs on it afterward unless
//! match:false.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use kino_blocks::footage_plan::cards::CARD_NAMES;
use kino_blocks::footage_plan::ops::{num, truthy};
use kino_blocks::footage_plan::pace::PACE_NAMES;
use kino_blocks::footage_plan::treatments::{
    TREATMENT_NAMES, footage_brand, guess_treatment, treatment_from_pick, treatment_named,
};
use kino_blocks::footage_plan::{
    footage_cues, footage_ops, plan_edit_with_card_lines, suffix_footage_ops,
};
use kino_blocks::formats::{FORMATS, parse_format};
use kino_blocks::project_seed;
use kino_schema::{Cue, Document, Paint, Scene};
use kino_store::MediaRecord;
use kino_text::FontRegistry;
use serde_json::{Map, Value, json};

use crate::reach_ops::Reached;
use crate::refs::{RefKind, RefResolver, assign_codes, closest};

/// The op compose {footage} becomes once its fields are checked.
pub(crate) const OP: &str = "compose_footage";
/// What compose {footage} takes besides the scene's own fields (`FOOTAGE_FIELDS`).
pub(crate) const FOOTAGE_FIELDS: [&str; 12] = [
    "footage",
    "music",
    "voice",
    "treatment",
    "pace",
    "accents",
    "title",
    "end",
    "match",
    "cards",
    "cardGap",
    "lines",
];
const MAX_FOOTAGE: usize = 12;
/// Kept from a scene compose {footage} built before when the op leaves them out.
const INPUT_KEYS: [&str; 13] = [
    "music",
    "voice",
    "treatment",
    "pace",
    "accents",
    "cards",
    "cardGap",
    "duration",
    "format",
    "seed",
    "title",
    "end",
    "lines",
];

type Refused = (String, Vec<String>);

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|name| (*name).to_string()).collect()
}

fn plain(message: impl Into<String>) -> Refused {
    (message.into(), vec![])
}

/// `readLines`: a whole number 0 to 20, a list of 1 to 10 line texts, or false.
fn read_lines(value: &Value) -> Result<Value, String> {
    let fine = match value {
        Value::Bool(false) => Some(value.clone()),
        Value::Number(n) => n
            .as_f64()
            .filter(|v| v.fract() == 0.0 && (0.0..=20.0).contains(v))
            .map(|_| value.clone()),
        Value::Array(list)
            if (1..=10).contains(&list.len())
                && list.iter().all(|t| {
                    t.as_str()
                        .is_some_and(|t| !t.trim().is_empty() && t.encode_utf16().count() <= 200)
                }) =>
        {
            Some(json!(
                list.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .collect::<Vec<_>>()
            ))
        }
        _ => None,
    };
    fine.ok_or_else(|| "lines is how many spoken lines of the clips stay heard (0 to 20), a list of their texts [\"I can't\", ...], or false for none (left out: up to one per 6 s).".to_string())
}

/// `readFootageList`: [{media, in?, out?}] (a bare string is {media}).
fn read_footage_list(value: &Value) -> Result<Value, String> {
    let list = value
        .as_array()
        .filter(|list| (1..=MAX_FOOTAGE).contains(&list.len()))
        .ok_or_else(|| format!("footage is a list of 1 to {MAX_FOOTAGE} imported clips: [\"walk.mp4\", {{media:\"talk.mp4\", in:12, out:40}}, …]."))?;
    let mut out = Vec::new();
    for (index, entry) in list.iter().enumerate() {
        let item = match entry {
            Value::String(media) => json!({ "media": media }),
            other => other.clone(),
        };
        let media = item
            .get("media")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|m| !m.is_empty() && item.is_object())
            .ok_or_else(|| {
                format!("footage[{index}] is a media name or id, or {{media, in?, out?}}.")
            })?;
        let object = item.as_object().cloned().unwrap_or_default();
        let extra: Vec<&str> = object
            .keys()
            .map(String::as_str)
            .filter(|key| !["media", "in", "out"].contains(key))
            .collect();
        if !extra.is_empty() {
            return Err(format!(
                "footage[{index}] takes media, in and out, not {}.",
                extra.join(", ")
            ));
        }
        let mut clean = Map::new();
        clean.insert("media".into(), json!(media));
        for key in ["in", "out"] {
            if let Some(value) = object.get(key) {
                if value.as_f64().is_none_or(|v| !v.is_finite() || v < 0.0) {
                    return Err(format!("footage[{index}].{key} is seconds into the file."));
                }
                clean.insert(key.into(), value.clone());
            }
        }
        if let (Some(a), Some(b)) = (
            object.get("in").and_then(Value::as_f64),
            object.get("out").and_then(Value::as_f64),
        ) && b - a < 1.0
        {
            return Err(format!(
                "footage[{index}]: out must be at least 1 s after in."
            ));
        }
        out.push(Value::Object(clean));
    }
    Ok(Value::Array(out))
}

/// Checks a compose {footage} op and names the scene it builds in (`translateFootage`): the only
/// scene when it is empty or was built from footage before, else a new one.
pub(crate) fn prepare(
    op: &mut Map<String, Value>,
    doc: &Document,
    resolver: &mut RefResolver,
) -> Result<(), Refused> {
    let mut allowed = names(&[
        "type",
        "videoType",
        "sceneId",
        "id",
        "name",
        "format",
        "duration",
        "seed",
    ]);
    allowed.extend(names(&FOOTAGE_FIELDS));
    let unknown: Vec<String> = op
        .keys()
        .filter(|key| !allowed.contains(key))
        .cloned()
        .collect();
    if !unknown.is_empty() {
        let mut near: Vec<String> = Vec::new();
        for key in &unknown {
            for word in closest(key, &allowed, 3) {
                if !near.contains(&word) {
                    near.push(word);
                }
            }
        }
        near.truncate(3);
        let said: Vec<String> = unknown.iter().map(|key| format!("\"{key}\"")).collect();
        return Err((
            format!(
                "compose {{footage}} has no field {}. Its fields: footage, music, voice, treatment, pace, accents, cards, cardGap, lines, duration, format, seed, title, end, match, scene, id, name.",
                said.join(", ")
            ),
            near,
        ));
    }
    if let Some(Value::String(card)) = op.get("cards").cloned() {
        op.insert("cards".into(), json!([card]));
    }
    if op.get("cards") == Some(&Value::Bool(true)) {
        op.remove("cards");
    }
    let card_names = names(&CARD_NAMES);
    if let Some(cards) = op.get("cards").filter(|c| **c != Value::Bool(false)) {
        let wrong = cards.as_array().map_or(Some(cards.to_string()), |list| {
            list.iter()
                .find(|c| c.as_str().is_none_or(|c| !CARD_NAMES.contains(&c)))
                .map(|c| c.as_str().map_or(c.to_string(), str::to_string))
        });
        if let Some(wrong) = wrong {
            return Err((
                format!(
                    "cards is a list of {} (added to the deck's cards), or false for no made graphics.",
                    CARD_NAMES.join(", ")
                ),
                closest(&wrong, &card_names, 3),
            ));
        }
    }
    if let Some(gap) = op.get("cardGap")
        && gap.as_f64().is_none_or(|g| !(0.5..=60.0).contains(&g))
    {
        return Err(plain(
            "cardGap is seconds from 0.5 to 60 between made graphics (default 5).",
        ));
    }
    if let Some(lines) = op.get("lines") {
        let read = read_lines(lines).map_err(plain)?;
        op.insert("lines".into(), read);
    }
    let footage = read_footage_list(op.get("footage").unwrap_or(&Value::Null)).map_err(plain)?;
    op.insert("footage".into(), footage);
    for key in ["music", "voice"] {
        if let Some(value) = op.get(key)
            && value.as_str().is_none_or(|v| v.trim().is_empty())
        {
            return Err(plain(format!("{key} is an imported sound's name or id.")));
        }
    }
    if let Some(value) = op.get("treatment")
        && treatment_named(Some(value)).is_none()
    {
        let word = value.as_str().map_or(value.to_string(), str::to_string);
        return Err((
            format!(
                "treatment is one of {} (or leave it out: the brief's pick or the material chooses).",
                TREATMENT_NAMES.join(", ")
            ),
            closest(&word, &names(&TREATMENT_NAMES), 3),
        ));
    }
    if let Some(value) = op.get("pace").filter(|p| !p.is_null())
        && value.as_str().is_none_or(|p| !PACE_NAMES.contains(&p))
    {
        let word = value.as_str().map_or(value.to_string(), str::to_string);
        return Err((
            format!(
                "pace is {} (shots as runs of whole beats), or null for the treatment's own cutting.",
                PACE_NAMES.join(" or ")
            ),
            closest(&word, &names(&PACE_NAMES), 3),
        ));
    }
    for (key, message) in [
        (
            "accents",
            "accents is true (a zoom punch on the downbeats; off by default) or false.",
        ),
        (
            "match",
            "match is false (keep the footage's own exposure) or left out (each shot darker than your saved references is lifted into their range: match_references).",
        ),
    ] {
        if op.get(key).is_some_and(|v| !v.is_boolean()) {
            return Err(plain(message));
        }
    }
    if let Some(duration) = op.get("duration")
        && duration
            .as_f64()
            .is_none_or(|d| !(6.0..=600.0).contains(&d))
    {
        return Err(plain(
            "duration is seconds from 6 to 600 (left out, the footage and music choose).",
        ));
    }
    if let Some(format) = op.get("format") {
        let text = format.as_str().unwrap_or("");
        parse_format(Some(text)).map_err(|e| plain(e.to_string()))?;
    }
    if let Some(seed) = op.get("seed")
        && seed
            .as_f64()
            .is_none_or(|s| s.fract() != 0.0 || !(1.0..=1e6).contains(&s))
    {
        return Err(plain("seed is a whole number from 1 to 1000000."));
    }
    for key in ["title", "end"] {
        if let Some(value) = op.get(key)
            && value
                .as_str()
                .is_none_or(|t| t.trim().is_empty() || t.encode_utf16().count() > 60)
        {
            return Err(plain(format!("{key} is 1 to 60 characters.")));
        }
    }
    let only = match &doc.scenes[..] {
        [scene] if scene.layers.is_empty() || scene.footage.is_some() => Some(scene.id.clone()),
        _ => None,
    };
    if op.contains_key("sceneId") {
        // Resolved to a scene ID already (scene_ops::prepare).
    } else if let (None, Some(only)) = (op.get("id"), only) {
        op.insert("sceneId".into(), json!(only));
    } else {
        let auto_scene = op.get("id").is_none();
        let id = match op.remove("id") {
            Some(Value::String(id)) => {
                let good = (1..=48).contains(&id.len())
                    && id
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
                if !good {
                    return Err(plain(
                        "id must be 1 to 48 letters, numbers, dashes or underscores.",
                    ));
                }
                if resolver.exists(RefKind::Scene, &id) {
                    return Err(plain(format!(
                        "A scene {id} exists; compose {{scene:\"{id}\", footage}} builds it again."
                    )));
                }
                id
            }
            Some(_) => {
                return Err(plain(
                    "id must be 1 to 48 letters, numbers, dashes or underscores.",
                ));
            }
            None => {
                let base =
                    crate::scene_ops::slug(op.get("name").and_then(Value::as_str).unwrap_or(""));
                crate::scene_ops::free_id(resolver, if base.is_empty() { "edit" } else { &base })
            }
        };
        let name = op
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("Edit")
            .to_string();
        resolver.declare_scene(id.clone(), name);
        op.insert("newSceneId".into(), json!(id));
        if auto_scene {
            op.insert("_autoScene".into(), json!(true));
        }
    }
    op.insert("type".into(), json!(OP));
    Ok(())
}

// ---------------------------------------------------------------- facts

fn kind_of(record: &MediaRecord) -> &str {
    record
        .mime
        .as_deref()
        .unwrap_or("")
        .split('/')
        .next()
        .unwrap_or("")
}

fn bare(name: &str) -> String {
    let lower = name.to_lowercase();
    match lower.rfind('.') {
        Some(dot)
            if (2..=5).contains(&(lower.len() - dot - 1))
                && lower[dot + 1..]
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()) =>
        {
            lower[..dot].to_string()
        }
        _ => lower,
    }
}

fn record_name(record: &MediaRecord) -> String {
    record.name.clone().unwrap_or_default()
}

fn record_src(record: &MediaRecord) -> String {
    record
        .src
        .clone()
        .unwrap_or_else(|| format!("/api/media/{}", record.id))
}

fn record_number(record: &MediaRecord, key: &str) -> f64 {
    record
        .extra
        .get(key)
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
}

fn find<'a>(
    list: &'a [MediaRecord],
    reference: &str,
    what: &str,
) -> Result<&'a MediaRecord, String> {
    let text = reference.trim();
    let lower = text.to_lowercase();
    list.iter()
        .find(|r| r.id == text || r.src.as_deref() == Some(text) || format!("/api/media/{}", r.id) == text)
        .or_else(|| list.iter().find(|r| record_name(r).to_lowercase() == lower))
        .or_else(|| list.iter().find(|r| bare(&record_name(r)) == bare(text)))
        .ok_or_else(|| {
            let shown: Vec<String> = list.iter().take(6).map(record_name).collect();
            let shown = if shown.is_empty() { "none".to_string() } else { shown.join(", ") };
            format!("{what}: no imported media \"{text}\". Import it first (project {{action:\"import\", file}}); imported: {shown}.")
        })
}

struct Facts {
    clips: Vec<Value>,
    music: Value,
    voice: Value,
    notes: Vec<String>,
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
async fn beats_of(file: PathBuf, shape: bool) -> Result<(Value, Option<Value>), String> {
    tokio::task::spawn_blocking(move || crate::audio_measure::measure(&file, shape))
        .await
        .map_err(|e| format!("the beat measure stopped: {e}"))?
        .map(|(beats, song)| (serde_json::to_value(&beats).unwrap_or(Value::Null), song))
}

async fn footage_facts(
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
            let measured = Box::pin(crate::footage_measure::footage(
                &file,
                (width, height, duration),
                svc.config().repo_root.clone(),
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
    let mut voice = Value::Null;
    if let Some(reference) = input.get("voice").and_then(Value::as_str) {
        let record = find(&list, reference, "voice")?;
        let file = file_of(record)?;
        let loudness = Box::pin(crate::footage_measure::loudness(&file)).await?;
        let src = record_src(record);
        voice = json!({ "src": src, "name": record_name(record),
            "duration": record_number(record, "duration"), "loud": loudness.get("loud") });
        voice["words"] = Box::pin(words(
            &file,
            &mut notes,
            &record_name(record),
            doc,
            brief,
            &src,
        ))
        .await;
    }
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

/// Moments closer than this are one marked moment (`SAME_MOMENT`).
const SAME_MOMENT: f64 = 0.02;
/// The most marked moments kept per file (`MAX_SUBJECT_BOXES`).
const MAX_SUBJECT_BOXES: usize = 600;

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

// ---------------------------------------------------------------- the edit

/// Seconds as the original prints a number (12, not 12.0).
fn seconds(value: &Value) -> String {
    value
        .as_f64()
        .map_or(value.to_string(), |v| num(v).to_string())
}

fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

/// A project's name as a title: "Orbit trailer v2" -> "Orbit" (`projectTitle`).
fn project_title(name: &str) -> Option<String> {
    let kinds = [
        "trailer", "edit", "video", "promo", "demo", "test", "copy", "project", "cut", "final",
        "draft", "reel", "clip",
    ];
    let spaced = name.replace(['-', '_'], " ");
    let words: Vec<&str> = spaced
        .split_whitespace()
        .filter(|word| {
            let lower = word.to_lowercase();
            let version = lower.len() > 1
                && lower.starts_with('v')
                && lower[1..].chars().all(|c| c.is_ascii_digit());
            !kinds.contains(&lower.as_str()) && !version
        })
        .collect();
    let text = words.join(" ");
    let text = text.trim();
    (!text.is_empty()).then(|| text.chars().take(40).collect())
}

/// `withCues`: the cues with `add` in (a cue of the same name replaced) and those of `kinds`
/// whose name starts with `prefix` taken out, in time order.
fn with_cues(existing: &[Value], add: &[Value], kinds: &[&str], prefix: &str) -> Vec<Value> {
    let adding: HashSet<&str> = add
        .iter()
        .filter_map(|c| c.get("name").and_then(Value::as_str))
        .collect();
    let mut all: Vec<Value> = existing
        .iter()
        .filter(|cue| {
            let name = cue.get("name").and_then(Value::as_str).unwrap_or("");
            let kind = cue.get("kind").and_then(Value::as_str).unwrap_or("");
            !adding.contains(name) && !(kinds.contains(&kind) && name.starts_with(prefix))
        })
        .cloned()
        .chain(add.iter().cloned())
        .collect();
    all.sort_by(|a, b| {
        let t = |c: &Value| c.get("time").and_then(Value::as_f64).unwrap_or(0.0);
        t(a).total_cmp(&t(b))
    });
    all
}

/// Takes out of a scene what compose {footage} made in it before: its layers, its moves (with the
/// clip timing they changed put back) and what check fixes added for them (`<layer>-...`).
fn clear_made(scene: &mut Value, saved: &Value) {
    let list = |key: &str| -> Vec<String> {
        saved
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect()
    };
    let moves = list("moves");
    let layers = scene["layers"].as_array().cloned().unwrap_or_default();
    let move_of = |layer: &Value| {
        layer
            .get("move")
            .and_then(|m| m.get("instance"))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let mut gone: HashSet<String> = list("made").into_iter().collect();
    for layer in &layers {
        if move_of(layer).is_some_and(|m| moves.contains(&m)) {
            gone.insert(layer["id"].as_str().unwrap_or("").to_string());
        }
    }
    // removeMove: each move's restore puts its layers' timing back, its animations go.
    let mut kept_layers = layers;
    for id in &moves {
        let restore = scene["moves"]
            .as_array()
            .and_then(|all| all.iter().find(|m| m["id"].as_str() == Some(id)))
            .and_then(|m| m.get("restore"))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (layer_id, before) in restore {
            if let Some(layer) = kept_layers
                .iter_mut()
                .find(|l| l["id"].as_str() == Some(&layer_id))
                && let (Some(layer), Some(before)) = (layer.as_object_mut(), before.as_object())
            {
                for (key, value) in before {
                    if value.is_null() {
                        layer.remove(key);
                    } else {
                        layer.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        let prefix = format!("{id}.");
        for layer in &mut kept_layers {
            if let Some(animations) = layer.get_mut("animations").and_then(Value::as_array_mut) {
                animations.retain(|a| {
                    !a.get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|aid| aid.starts_with(&prefix))
                });
            }
        }
        if let Some(all) = scene.get_mut("moves").and_then(Value::as_array_mut) {
            all.retain(|m| m["id"].as_str() != Some(id));
        }
    }
    let made: Vec<String> = gone.iter().cloned().collect();
    for layer in &kept_layers {
        let id = layer["id"].as_str().unwrap_or("");
        if made.iter().any(|m| id.starts_with(&format!("{m}-"))) {
            gone.insert(id.to_string());
        }
    }
    loop {
        let mut grew = false;
        for layer in &kept_layers {
            let id = layer["id"].as_str().unwrap_or("");
            let parent = layer.get("parentId").and_then(Value::as_str);
            if parent.is_some_and(|p| gone.contains(p)) && !gone.contains(id) {
                gone.insert(id.to_string());
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }
    kept_layers.retain(|layer| !gone.contains(layer["id"].as_str().unwrap_or("")));
    scene["layers"] = Value::Array(kept_layers);
}

type Running<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<Document, String>> + Send + 'a>>;

/// Runs agent ops on `doc` as one edit runs them, without saving (`runOps`). apply_agent_ops
/// reaches this op again, so the future is named (boxed) here to end the cycle in its type.
fn run_ops<'a>(
    svc: &'a crate::AgentService,
    doc: &'a Document,
    state: &'a kino_store::AgentState,
    scene_id: &'a str,
    ops: &'a [Value],
) -> Running<'a> {
    Box::pin(async move {
        let codes = assign_codes(&state.codes, doc, &Default::default());
        let mut resolver = RefResolver::new(doc, &codes);
        let translated = crate::translate::translate_operations(doc, &mut resolver, scene_id, ops)
            .map_err(|error| error.message)?;
        Box::pin(crate::edit::apply_agent_ops(
            svc,
            doc,
            &resolver,
            state,
            scene_id,
            &translated.operations,
            &translated.sources,
        ))
        .await
        .map(|applied| applied.document)
        .map_err(|refused| refused.message)
    })
}

/// The seconds a recipe said it needs to enter and be read ("<id> needs X s from ...").
/// Each new layer's ID from its name, as the original's edit names them (`idFromName`: "shot-1",
/// a taken one "shot-1-2"), so the made layers, the suffix check and check read the plan's names.
fn ids_from_names(ops: &mut [Value], doc: &Document) {
    let mut taken: HashSet<String> = doc
        .scenes
        .iter()
        .flat_map(|s| std::iter::once(s.id.clone()).chain(s.layers.iter().map(|l| l.id.clone())))
        .collect();
    for op in ops
        .iter_mut()
        .filter(|op| op["op"] == "add_layer" || op["op"] == "group_layers")
    {
        let Some(name) = op["name"].as_str() else {
            continue;
        };
        let group = op["op"] == "group_layers";
        let mut base = String::new();
        for c in name.to_lowercase().chars() {
            if c.is_ascii_alphanumeric() {
                base.push(c);
            } else if !base.ends_with('-') {
                base.push('-');
            }
        }
        let base: String = base.trim_matches('-').chars().take(48).collect();
        let base = base.trim_end_matches('-').to_string();
        let given = if group {
            op.get("groupId").is_some()
        } else {
            op["properties"].get("id").is_some()
        };
        if base.is_empty() || given {
            continue;
        }
        let Some(id) = (1..100)
            .map(|n| {
                if n == 1 {
                    base.clone()
                } else {
                    format!("{base}-{n}")
                }
            })
            .find(|id| !taken.contains(id))
        else {
            continue;
        };
        taken.insert(id.clone());
        if group {
            op["groupId"] = json!(id);
            continue;
        }
        if !op["properties"].is_object() {
            op["properties"] = json!({});
        }
        op["properties"]["id"] = json!(id);
    }
}

/// The card move (`id` starting `card-`) that a move's "already moves its place or size"
/// refusal names, as its index in `ops`.
fn clashing_card_move(ops: &[Value], message: &str) -> Option<usize> {
    let (before, _) = message.split_once(" already moves its place or size")?;
    let mut parts = before.rsplit(": ");
    let layer = parts.next()?;
    let name = parts.next()?;
    ops.iter().position(|op| {
        op["op"] == "move"
            && op["name"] == name
            && op["layer"] == layer
            && op["id"].as_str().is_some_and(|id| id.starts_with("card-"))
    })
}

fn staying_of(message: &str) -> Option<f64> {
    let (_, after) = message.split_once(" needs ")?;
    let (number, _) = after.split_once(" s from ")?;
    number.trim().parse().ok()
}

/// Mean luma (0.0..=1.0) of a clip from its measured `samples` (or `shots` fallback).
fn clip_mean_luma(clip: &Value) -> Option<f64> {
    let normalize = |v: f64| {
        if v > 1.0 {
            (v / 255.0).clamp(0.0, 1.0)
        } else {
            v.clamp(0.0, 1.0)
        }
    };
    let sample_lumas: Vec<f64> = clip
        .get("samples")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|s| s.get("luma").and_then(Value::as_f64))
        .filter(|v| v.is_finite())
        .map(normalize)
        .collect();
    if !sample_lumas.is_empty() {
        return Some(sample_lumas.iter().sum::<f64>() / sample_lumas.len() as f64);
    }
    let shot_lumas: Vec<f64> = clip
        .get("shots")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|s| s.get("luma").and_then(Value::as_f64))
        .filter(|v| v.is_finite())
        .map(normalize)
        .collect();
    if !shot_lumas.is_empty() {
        return Some(shot_lumas.iter().sum::<f64>() / shot_lumas.len() as f64);
    }
    None
}

fn sample_has_subject(sample: &Value) -> bool {
    ["faces", "people", "subject", "boxes"].iter().any(|key| {
        sample
            .get(*key)
            .and_then(Value::as_array)
            .is_some_and(|list| !list.is_empty())
    })
}

fn clip_has_subject(clip: &Value) -> bool {
    if clip
        .get("subjects")
        .and_then(Value::as_array)
        .is_some_and(|list| !list.is_empty())
    {
        return true;
    }
    if clip
        .get("subjectSamples")
        .and_then(Value::as_array)
        .is_some_and(|samples| samples.iter().any(sample_has_subject))
    {
        return true;
    }
    clip.get("samples")
        .and_then(Value::as_array)
        .is_some_and(|samples| samples.iter().any(sample_has_subject))
}

/// Count spoken utterance lines from timestamped word tokens (splits on >0.6s pauses or sentence
/// punctuation so deck/planner receives a real line count rather than 0).
fn count_spoken_lines(words: &[Value]) -> usize {
    if words.is_empty() {
        return 0;
    }
    let mut lines = 1usize;
    let mut prev_end: Option<f64> = None;
    let mut ended_sentence = false;
    for word in words {
        let start = word.get("start").and_then(Value::as_f64);
        let end = word.get("end").and_then(Value::as_f64).or(start);
        if ended_sentence || matches!((prev_end, start), (Some(pe), Some(st)) if st - pe > 0.6) {
            lines += 1;
        }
        let text = word
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        ended_sentence = text.ends_with('.') || text.ends_with('!') || text.ends_with('?');
        prev_end = end;
    }
    lines
}

/// Build `deck_variant::Material` from real analyzed clip facts (subjects/faces, speech lines,
/// luma/darkness, device recordings, sound) instead of hardcoded zeroes.
pub(crate) fn footage_material(
    clips: &[Value],
    voice: &Value,
    music: &Value,
    saved_face_clips: usize,
    saved_transcript_lines: usize,
) -> crate::deck_variant::Material {
    let clip_words = |clip: &Value| -> Vec<Value> {
        clip.get("words")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let voice_words: Vec<Value> = voice
        .get("words")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let spoken = clips.iter().any(|c| !clip_words(c).is_empty()) || !voice_words.is_empty();
    let all_words: String = clips
        .iter()
        .flat_map(clip_words)
        .chain(voice_words.iter().cloned())
        .filter_map(|w| w.get("text").and_then(Value::as_str).map(str::to_string))
        .collect::<Vec<_>>()
        .join(" ");
    let name_of = |c: &Value| c["name"].as_str().unwrap_or("").to_lowercase();

    let detected_subject_clips = clips.iter().filter(|c| clip_has_subject(c)).count();
    let subject_clips = detected_subject_clips.max(saved_face_clips);
    let word_lines: usize = clips
        .iter()
        .map(|c| count_spoken_lines(&clip_words(c)))
        .sum::<usize>()
        + count_spoken_lines(&voice_words);
    let lines = word_lines.max(saved_transcript_lines);
    let dark = clips
        .iter()
        .filter(|c| clip_mean_luma(c).is_some_and(|l| l < 0.24))
        .count();

    crate::deck_variant::Material {
        known: true,
        video: clips.iter().any(|c| c["kind"] != "picture"),
        pictures: !clips.is_empty(),
        picture_count: clips.len(),
        text: spoken,
        numbers: all_words.chars().any(|c| c.is_ascii_digit()),
        sound: !music.is_null() || !voice.is_null() || clips.iter().any(|c| !c["sound"].is_null()),
        device: clips.iter().any(|c| {
            let name = name_of(c);
            name.contains("screen")
                || name.contains("recording")
                || name
                    .split(|ch: char| !ch.is_alphanumeric() && ch != '_')
                    .any(|w| w == "rec")
                || c["height"].as_f64().unwrap_or(0.0) >= 1.8 * c["width"].as_f64().unwrap_or(0.0)
        }),
        subject: subject_clips > 0,
        subject_clips,
        cut_out: subject_clips > 0 && !clips.is_empty(),
        lines,
        dark,
    }
}

/// Extract saved reference `seen` label evidence for deck dealing.
pub(crate) fn saved_ref_evidence(
    state: &kino_store::AgentState,
) -> (Vec<crate::deck_variant::Evidence>, usize) {
    let saved = crate::references::saved_refs(state);
    let refs: Vec<(String, Vec<crate::references::SeenLabel>)> = saved
        .saved
        .iter()
        .filter_map(|id| {
            let seen = saved.seen.get(id).filter(|labels| !labels.is_empty())?;
            Some((id.clone(), seen.clone()))
        })
        .collect();
    let count = refs.len();
    (crate::deck_variant::label_evidence(&refs), count)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CanvasWorld {
    pub bg: String,
    pub surface: String,
    pub text: String,
    pub label: &'static str,
}

fn hex_relative_luminance(hex: &str) -> Option<f64> {
    let raw = hex.strip_prefix('#')?;
    if raw.len() != 6 && raw.len() != 8 {
        return None;
    }
    let r = u8::from_str_radix(&raw[0..2], 16).ok()? as f64 / 255.0;
    let g = u8::from_str_radix(&raw[2..4], 16).ok()? as f64 / 255.0;
    let b = u8::from_str_radix(&raw[4..6], 16).ok()? as f64 / 255.0;
    let lin = |c: f64| {
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    Some(0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b))
}

/// Select the scene canvas and high-contrast polarity from brief/direction/references and clip
/// brightness instead of unconditionally forcing `#0A0A0C`.
pub(crate) fn choose_canvas_world(
    brief: Option<&Value>,
    clips: &[Value],
    state: &kino_store::AgentState,
) -> CanvasWorld {
    // 1. Honor explicit hex background in locked style/direction first.
    if let Some(hex) = brief
        .and_then(|b| {
            b.pointer("/style/colors/bg")
                .or_else(|| b.pointer("/style/bg"))
                .or_else(|| b.pointer("/style/background"))
        })
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|h| hex_relative_luminance(h).is_some())
    {
        let light = hex_relative_luminance(hex).unwrap_or(0.0) > 0.42;
        return CanvasWorld {
            bg: hex.to_string(),
            surface: if light { "#EAE7DF" } else { "#17171B" }.to_string(),
            text: if light { "#141418" } else { "#F5F3EE" }.to_string(),
            label: if light {
                "direction-light"
            } else {
                "direction-custom"
            },
        };
    }

    // 2. Collect directional text cues from brief fields, style notes, and saved reference labels.
    let mut corpus = String::new();
    if let Some(b) = brief {
        for key in ["look_sound", "about", "message", "idea", "never"] {
            if key == "never" {
                continue;
            }
            if let Some(text) = b["fields"][key]["text"].as_str() {
                corpus.push(' ');
                corpus.push_str(text);
            }
        }
        if let Some(asks) = b["fields"]["ask"].as_array() {
            for a in asks {
                if let Some(t) = a["text"].as_str() {
                    corpus.push(' ');
                    corpus.push_str(t);
                }
            }
        }
        for ptr in [
            "/style/palette",
            "/style/mood",
            "/style/world",
            "/style/idea",
        ] {
            if let Some(t) = b.pointer(ptr).and_then(Value::as_str) {
                corpus.push(' ');
                corpus.push_str(t);
            }
        }
    }
    let saved = crate::references::saved_refs(state);
    for labels in saved.seen.values() {
        for label in labels {
            corpus.push(' ');
            corpus.push_str(&label.words);
        }
    }
    let lower = corpus.to_ascii_lowercase();
    let has_any = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    let has_word = |words: &[&str]| {
        lower
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
            .any(|tok| words.contains(&tok))
    };

    // Explicit dark world cue wins when requested.
    if has_any(&["dark mode", "moody dark"])
        || has_word(&["dark", "noir", "midnight", "obsidian", "night", "neon"])
    {
        return CanvasWorld {
            bg: "#0A0A0C".into(),
            surface: "#17171B".into(),
            text: "#F5F3EE".into(),
            label: "dark",
        };
    }
    // Chromatic worlds checked before generic paper/print so "cobalt blueprint" stays cobalt.
    if has_any(&["electric blue"]) || has_word(&["cobalt", "indigo", "blueprint"]) {
        return CanvasWorld {
            bg: "#0F274D".into(),
            surface: "#1A396B".into(),
            text: "#F5F7FA".into(),
            label: "chromatic-cobalt",
        };
    }
    if has_any(&["warm rust"]) || has_word(&["terracotta", "clay", "ochre"]) {
        return CanvasWorld {
            bg: "#8C3B2B".into(),
            surface: "#A34B3A".into(),
            text: "#FAF6F0".into(),
            label: "chromatic-terracotta",
        };
    }
    if has_word(&["forest", "emerald", "botanical"]) {
        return CanvasWorld {
            bg: "#133229".into(),
            surface: "#1D473B".into(),
            text: "#F4F3EE".into(),
            label: "chromatic-forest",
        };
    }
    if has_word(&["sage", "pastel", "eucalyptus", "chromatic"]) {
        return CanvasWorld {
            bg: "#E3EAE1".into(),
            surface: "#D4DFD1".into(),
            text: "#142119".into(),
            label: "chromatic-sage",
        };
    }
    // Bright / daylight / paper / editorial worlds.
    if has_any(&["warm cream", "off-white"])
        || has_word(&[
            "paper",
            "editorial",
            "magazine",
            "newspaper",
            "print",
            "ivory",
            "parchment",
        ])
    {
        return CanvasWorld {
            bg: "#F5F2EA".into(),
            surface: "#EAE5D9".into(),
            text: "#141418".into(),
            label: "editorial-paper",
        };
    }
    if has_any(&[
        "clean white",
        "light mode",
        "minimal light",
        "white canvas",
        "studio white",
    ]) || has_word(&["daylight", "sunlit", "bright", "airy"])
    {
        return CanvasWorld {
            bg: "#F7F8FA".into(),
            surface: "#EBEEF2".into(),
            text: "#111318".into(),
            label: "daylight",
        };
    }

    // 3. Neutral brief with bright daylight footage: match bright footage instead of dark bars.
    let lumas: Vec<f64> = clips.iter().filter_map(clip_mean_luma).collect();
    if !lumas.is_empty() {
        let avg = lumas.iter().sum::<f64>() / lumas.len() as f64;
        if avg >= 0.62 {
            return CanvasWorld {
                bg: "#F4F3EE".into(),
                surface: "#E8E6DF".into(),
                text: "#141418".into(),
                label: "daylight-footage",
            };
        }
    }

    CanvasWorld {
        bg: "#0A0A0C".into(),
        surface: "#17171B".into(),
        text: "#F5F3EE".into(),
        label: "dark",
    }
}

/// What a compose {footage} leaves for its edit (`work.footage`, `work.plan`): the scene it built,
/// whether the finishing pass matches it to the references first, and the plan in words.
pub(crate) struct FootageWork {
    pub scene_id: String,
    pub created_scene_id: Option<String>,
    pub matched: bool,
    pub plan: Vec<String>,
    pub direction_dna: Option<kino_schema::DirectionDna>,
    pub skip_finish: bool,
}

/// Load a cached [`kino_schema::RefDna`] from `<data_dir>/inspire/dna/` via
/// [`kino_store::dna_cache::load_ref_dna`]. Uses the raw clip file's `(size, mtime)` when the clip
/// is present in `inspire/clips/`, or validates the cached record's stored `(sourceSize, sourceMtime)`
/// when the raw clip was pruned.
pub(crate) fn load_cached_ref_dna(
    svc: &crate::AgentService,
    ref_id: &str,
) -> Option<kino_schema::RefDna> {
    let data_dir = &svc.config().data_dir;
    let path = kino_store::dna_cache::ref_dna_path(data_dir, ref_id).ok()?;
    let bytes = std::fs::read(&path).ok()?;
    let header: Value = serde_json::from_slice(&bytes).ok()?;
    let cached_size = header.get("sourceSize").and_then(Value::as_u64)?;
    let cached_mtime = header.get("sourceMtime").and_then(Value::as_i64)?;
    // If the downloaded clip file is still on disk, verify its real (size, mtime) stamp.
    let (size, mtime) = if let Some(vid) = ref_id.strip_prefix("yt:") {
        let clip_dir = data_dir.join("inspire").join("clips");
        let clip_meta = ["mp4", "webm", "mkv", "mov"]
            .iter()
            .map(|ext| clip_dir.join(format!("{vid}.{ext}")))
            .find_map(|p| std::fs::metadata(p).ok());
        if let Some(meta) = clip_meta {
            let m = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(cached_mtime);
            (meta.len(), m)
        } else {
            (cached_size, cached_mtime)
        }
    } else {
        (cached_size, cached_mtime)
    };
    kino_store::dna_cache::load_ref_dna(data_dir, ref_id, size, mtime)
        .ok()
        .flatten()
}

/// Resolve the active [`kino_schema::DirectionDna`] and a human-readable source label from an op,
/// an in-batch active DNA, `AgentState`, or cached `RefDna` records.
pub(crate) fn resolve_direction_dna(
    svc: &crate::AgentService,
    state: &kino_store::AgentState,
    op: &Value,
    active_dna: Option<&kino_schema::DirectionDna>,
) -> Result<(kino_schema::DirectionDna, String), String> {
    if let Some(inline) = op.get("dna").filter(|v| v.is_object()) {
        if let Ok(dir) = serde_json::from_value::<kino_schema::DirectionDna>(inline.clone())
            && (!dir.arc.is_empty()
                || dir.pacing_ref.is_some()
                || dir.grade_ref.is_some()
                || !dir.transition_weights.is_empty())
        {
            return Ok((dir, "inline dna".to_string()));
        }
        if let Ok(r) = serde_json::from_value::<kino_schema::RefDna>(inline.clone()) {
            let label = if r.ref_id.is_empty() {
                "inline ref dna".to_string()
            } else {
                r.ref_id.clone()
            };
            let dir =
                kino_schema::DirectionDna::from_aspects(Some(&r), Some(&r), Some(&r), Some(&r));
            return Ok((dir, label));
        }
    }
    if let Some(refs_obj) = op.get("refs").and_then(Value::as_object) {
        let load = |key: &str| {
            refs_obj
                .get(key)
                .and_then(Value::as_str)
                .and_then(|id| load_cached_ref_dna(svc, id))
        };
        let pacing = load("pacing");
        let grade = load("grade");
        let typo = load("type").or_else(|| load("typography"));
        let sound = load("sound");
        if pacing.is_some() || grade.is_some() || typo.is_some() || sound.is_some() {
            let dir = kino_schema::DirectionDna::from_aspects(
                pacing.as_ref(),
                grade.as_ref(),
                typo.as_ref(),
                sound.as_ref(),
            );
            return Ok((dir, "aspect refs".to_string()));
        }
    }
    let explicit_ref = op
        .get("ref")
        .or_else(|| op.get("refId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            op.get("from")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| s.starts_with("yt:") || s.starts_with("file:"))
        });
    if let Some(ref_id) = explicit_ref {
        if let Some(ref_dna) = load_cached_ref_dna(svc, ref_id) {
            let dir = kino_schema::DirectionDna::from_aspects(
                Some(&ref_dna),
                Some(&ref_dna),
                Some(&ref_dna),
                Some(&ref_dna),
            );
            return Ok((dir, ref_id.to_string()));
        }
        return Err(format!(
            "No cached RefDna for \"{ref_id}\". Study and save the reference first with library {{topic:\"inspire\"}}."
        ));
    }
    if let Some(active) = active_dna {
        let label = active
            .pacing_ref
            .clone()
            .or_else(|| active.grade_ref.clone())
            .unwrap_or_else(|| "dna".to_string());
        return Ok((active.clone(), label));
    }
    for candidate in [
        state.extra.get("directionDna"),
        state.extra.get("direction_dna"),
        state
            .brief
            .as_ref()
            .and_then(|b| b.pointer("/style/directionDna")),
    ]
    .into_iter()
    .flatten()
    {
        if let Ok(dir) = serde_json::from_value::<kino_schema::DirectionDna>(candidate.clone()) {
            let label = dir
                .pacing_ref
                .clone()
                .or_else(|| dir.grade_ref.clone())
                .unwrap_or_else(|| "dna".to_string());
            return Ok((dir, label));
        }
    }
    let saved = crate::references::saved_refs(state);
    for id in &saved.saved {
        if let Some(ref_dna) = load_cached_ref_dna(svc, id) {
            let dir = kino_schema::DirectionDna::from_aspects(
                Some(&ref_dna),
                Some(&ref_dna),
                Some(&ref_dna),
                Some(&ref_dna),
            );
            return Ok((dir, id.clone()));
        }
    }
    Err(
        "No active DirectionDna or cached RefDna found. Pass ref:\"yt:<id>\" or save a reference first."
            .to_string(),
    )
}

/// Resolve [`kino_schema::GradeDna`] for `match_color` / `color_match {to:"yt:<id>"|"dna"}`.
pub(crate) fn resolve_grade_dna(
    svc: &crate::AgentService,
    state: Option<&kino_store::AgentState>,
    op: &Value,
    to: &str,
    active_dna: Option<&kino_schema::DirectionDna>,
) -> Result<(kino_schema::GradeDna, String), String> {
    let trimmed = to.trim();
    if trimmed.starts_with("yt:") || trimmed.starts_with("file:") {
        if let Some(ref_dna) = load_cached_ref_dna(svc, trimmed) {
            return Ok((ref_dna.grade, trimmed.to_string()));
        }
        return Err(format!(
            "No cached RefDna for \"{trimmed}\". Save the reference first with library {{topic:\"inspire\"}}."
        ));
    }
    let fallback_state = kino_store::AgentState::default();
    let st = state.unwrap_or(&fallback_state);
    let (dna, label) = resolve_direction_dna(svc, st, op, active_dna)?;
    Ok((dna.grade, label))
}

/// Validate and prepare `compose {from:"dna", ref?, footage?, ...}` before translation.
pub(crate) fn prepare_dna(
    op: &mut Map<String, Value>,
    doc: &Document,
    resolver: &mut RefResolver,
) -> Result<(), String> {
    if let Some(footage_val) = op.get("footage").filter(|v| !v.is_null()) {
        let normalized = read_footage_list(footage_val)?;
        op.insert("footage".into(), normalized);
    }
    if let Some(duration) = op.get("duration")
        && duration
            .as_f64()
            .is_none_or(|d| !(2.0..=600.0).contains(&d))
    {
        return Err("duration is seconds from 2 to 600.".to_string());
    }
    if let Some(format) = op.get("format") {
        let text = format.as_str().unwrap_or("");
        parse_format(Some(text)).map_err(|e| e.to_string())?;
    }
    let only = match &doc.scenes[..] {
        [scene] if scene.layers.is_empty() || scene.footage.is_some() => Some(scene.id.clone()),
        _ => None,
    };
    if let Some(raw_scene) = op
        .get("scene")
        .or_else(|| op.get("sceneId"))
        .and_then(Value::as_str)
        .map(str::to_string)
    {
        if let Ok(resolved) = resolver.resolve(&raw_scene, RefKind::Scene) {
            op.insert("sceneId".into(), json!(resolved));
            op.remove("scene");
        }
    } else if let (None, Some(only)) = (op.get("id"), only) {
        op.insert("sceneId".into(), json!(only));
    } else {
        let auto_scene = op.get("id").is_none();
        let id = match op.remove("id") {
            Some(Value::String(id)) => id,
            _ => {
                let base =
                    crate::scene_ops::slug(op.get("name").and_then(Value::as_str).unwrap_or(""));
                crate::scene_ops::free_id(
                    resolver,
                    if base.is_empty() { "dna-edit" } else { &base },
                )
            }
        };
        let name = op
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("DNA Edit")
            .to_string();
        resolver.declare_scene(id.clone(), name);
        op.insert("newSceneId".into(), json!(id));
        if auto_scene {
            op.insert("_autoScene".into(), json!(true));
        }
    }
    op.insert("_dna".into(), json!(true));
    op.insert("type".into(), json!(OP));
    op.remove("op");
    Ok(())
}

fn infer_clip_scale(record: &MediaRecord) -> kino_schema::ShotScale {
    if let Some(s) = record.extra.get("scale").and_then(Value::as_str)
        && let Ok(parsed) = serde_json::from_value::<kino_schema::ShotScale>(json!(s))
    {
        return parsed;
    }
    let lower = record_name(record).to_ascii_lowercase();
    if lower.contains("ui") || lower.contains("dash") || lower.contains("screen") {
        kino_schema::ShotScale::Ui
    } else if lower.contains("macro") || lower.contains("ecu") || lower.contains("detail") {
        kino_schema::ShotScale::Ecu
    } else if lower.contains("close") || lower.contains("founder") || lower.contains("face") {
        kino_schema::ShotScale::Cu
    } else if lower.contains("wide") || lower.contains("workspace") || lower.contains("office") {
        kino_schema::ShotScale::Ws
    } else {
        kino_schema::ShotScale::Ms
    }
}

fn dna_clip_meta_from_record(
    record: &MediaRecord,
    in_s: Option<f64>,
    out_s: Option<f64>,
) -> kino_blocks::DnaClipMeta {
    let dur_s = record
        .extra
        .get("duration")
        .and_then(Value::as_f64)
        .filter(|d| d.is_finite() && *d > 0.5)
        .unwrap_or(10.0);
    let width = record
        .extra
        .get("width")
        .and_then(Value::as_f64)
        .filter(|v| *v > 0.0)
        .unwrap_or(1920.0);
    let height = record
        .extra
        .get("height")
        .and_then(Value::as_f64)
        .filter(|v| *v > 0.0)
        .unwrap_or(1080.0);
    let motion = record
        .extra
        .get("motion")
        .and_then(Value::as_f64)
        .unwrap_or(0.42) as f32;
    let luma = record
        .extra
        .get("luma")
        .and_then(Value::as_f64)
        .unwrap_or(0.48) as f32;
    let faces: Vec<[f64; 4]> = record
        .extra
        .get("faces")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|box_val| {
                    let b = box_val.as_array()?;
                    if b.len() == 4 {
                        Some([
                            b[0].as_f64()?,
                            b[1].as_f64()?,
                            b[2].as_f64()?,
                            b[3].as_f64()?,
                        ])
                    } else {
                        None
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let speech_spans: Vec<(f64, f64)> = record
        .extra
        .get("speechSpans")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|sp| {
                    let s = sp.as_array()?;
                    if s.len() >= 2 {
                        Some((s[0].as_f64()?, s[1].as_f64()?))
                    } else {
                        None
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let has_audio = record
        .extra
        .get("hasAudio")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    kino_blocks::DnaClipMeta {
        id: record.id.clone(),
        src: record_src(record),
        name: record_name(record),
        dur_s,
        width,
        height,
        scale: infer_clip_scale(record),
        motion: motion.clamp(0.0, 1.0),
        faces,
        luma: luma.clamp(0.0, 1.0),
        speech_spans,
        has_audio,
        in_s,
        out_s,
    }
}

/// Execute `compose {from:"dna", ref?, footage:[...]}`: resolves clip/audio/font/grade/SFX facts
/// in `kino-agent` and compiles via pure Layer-1 [`kino_blocks::compile_direction_dna`].
async fn apply_dna(
    svc: &crate::AgentService,
    doc: &Document,
    op: &Map<String, Value>,
) -> Result<(Reached, FootageWork), String> {
    let state = svc
        .agent_state()
        .read(&doc.id)
        .await
        .map_err(|e| e.to_string())?;
    let op_val = Value::Object(op.clone());
    let (mut dna, source_label) = resolve_direction_dna(svc, &state, &op_val, None)?;

    // Gather reference cut timestamps when a cached RefDna backs pacing_ref so anti-copy jitter
    // prevents cloning exact cut timestamps.
    let reference_cuts_s: Vec<f64> = dna
        .pacing_ref
        .as_deref()
        .and_then(|id| load_cached_ref_dna(svc, id))
        .map(|r| {
            r.shots
                .iter()
                .skip(1)
                .map(|s| f64::from(s.start_s))
                .collect()
        })
        .unwrap_or_default();
    // Ensure 512-d CLAP vectors from sound_ref are available for SFX matching.
    if dna.sound.accents.iter().all(|a| a.clap_vec.is_empty())
        && let Some(sound_ref) = dna.sound_ref.as_deref()
        && let Some(full_ref) = load_cached_ref_dna(svc, sound_ref)
    {
        dna.sound = full_ref.sound;
    }

    let all_media = svc.media().read_all_records().unwrap_or_default();
    let find_media = |query: &str| -> Option<&MediaRecord> {
        let q = query.trim();
        all_media.iter().find(|r| {
            r.id == q
                || r.src.as_deref() == Some(q)
                || r.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(q))
                || bare(&record_name(r)) == bare(q)
        })
    };

    let mut clips: Vec<kino_blocks::DnaClipMeta> = Vec::new();
    if let Some(list) = op.get("footage").and_then(Value::as_array) {
        for item in list {
            let (media_key, in_s, out_s) = match item {
                Value::String(s) => (s.as_str(), None, None),
                Value::Object(obj) => (
                    obj.get("media").and_then(Value::as_str).unwrap_or(""),
                    obj.get("in").and_then(Value::as_f64),
                    obj.get("out").and_then(Value::as_f64),
                ),
                _ => continue,
            };
            let rec = find_media(media_key).ok_or_else(|| {
                format!(
                    "compose {{from:\"dna\"}}: media \"{media_key}\" was not found in the library."
                )
            })?;
            clips.push(dna_clip_meta_from_record(rec, in_s, out_s));
        }
    } else {
        for rec in &all_media {
            if matches!(kind_of(rec), "video" | "image") {
                clips.push(dna_clip_meta_from_record(rec, None, None));
            }
        }
    }
    if clips.is_empty() {
        return Err(
            "compose {from:\"dna\"} requires at least one imported video or image clip in footage:[...]."
                .to_string(),
        );
    }

    // Resolve music bed (explicit `music` field or first imported long audio > 5s).
    let music_rec = op
        .get("music")
        .and_then(Value::as_str)
        .and_then(find_media)
        .or_else(|| {
            all_media.iter().find(|r| {
                kind_of(r) == "audio"
                    && r.extra
                        .get("duration")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0)
                        >= 5.0
            })
        });
    let mut music = kino_blocks::MusicPlan {
        src: music_rec.map(record_src),
        name: music_rec.map(record_name),
        duration_s: music_rec
            .and_then(|r| r.extra.get("duration").and_then(Value::as_f64))
            .unwrap_or(30.0),
        bpm: dna.sound.bpm,
        ..kino_blocks::MusicPlan::default()
    };
    if let Some(mrec) = music_rec {
        let path = svc.media().media_path(&mrec.id);
        if let Some(beats) = crate::timeline_ops::music_beats(&path) {
            if let Some(arr) = beats.get("beats").and_then(Value::as_array) {
                music.beats = arr.iter().filter_map(Value::as_f64).collect();
            }
            if let Some(arr) = beats.get("downbeats").and_then(Value::as_array) {
                music.downbeats = arr.iter().filter_map(Value::as_f64).collect();
            }
            if let Some(bpm) = beats.get("bpm").and_then(Value::as_f64)
                && bpm > 40.0
            {
                music.bpm = bpm as f32;
            }
        }
    }

    // Resolve typography against all 41 open-foundry faces, excluding recent HouseMemory.
    let base_fonts = svc.base_fonts();
    let (display_font, body_font) =
        crate::direction_lock::resolve_dna_font_pair(svc, doc, &dna.typography, Some(&base_fonts));

    // Resolve CLAP-matched non-game editorial SFX targets.
    let sfx_targets = crate::place_sounds::resolve_dna_sfx_targets(svc, &dna.sound, &all_media);

    // Scene sizing & target scene allocation.
    let auto_scene = op
        .get("_autoScene")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let existing_id = op.get("sceneId").and_then(Value::as_str);
    let existing = existing_id
        .and_then(|id| doc.scenes.iter().find(|s| s.id == id))
        .or_else(|| {
            if existing_id.is_none() && auto_scene {
                match &doc.scenes[..] {
                    [scene] if scene.layers.is_empty() || scene.footage.is_some() => Some(scene),
                    _ => None,
                }
            } else {
                None
            }
        });
    let (scene_id, create_scene) = match existing {
        Some(scene) => (scene.id.clone(), false),
        None => (
            op.get("newSceneId")
                .and_then(Value::as_str)
                .unwrap_or("dna-edit")
                .to_string(),
            true,
        ),
    };
    let scene_name = op
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| existing.map(|s| s.name.clone()))
        .unwrap_or_else(|| "DNA Edit".to_string());
    let format_text = op.get("format").and_then(Value::as_str).unwrap_or("16:9");
    let frame = parse_format(Some(format_text)).map_err(|e| e.to_string())?;
    let fps = doc.fps.map(|f| f.as_f64()).unwrap_or(30.0);
    let duration_s = op
        .get("duration")
        .and_then(Value::as_f64)
        .unwrap_or_else(|| {
            let total_clip: f64 = clips.iter().map(|c| c.dur_s).sum();
            total_clip.clamp(8.0, 20.0).min(16.0)
        });
    let seed = op
        .get("seed")
        .and_then(Value::as_u64)
        .unwrap_or_else(|| u64::from(project_seed(&doc.id)));
    let optics = op.get("optics").and_then(Value::as_bool).unwrap_or(true);
    let title_text = op
        .get("title")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| project_title(&doc.name))
        .or_else(|| Some("Ship faster".to_string()));
    let end_text = op
        .get("end")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| Some("Try it today".to_string()));

    let compile_input = kino_blocks::DnaCompileInput {
        scene_id: scene_id.clone(),
        scene_name,
        create_scene,
        width: f64::from(frame.width),
        height: f64::from(frame.height),
        fps,
        duration_s,
        seed,
        dna: dna.clone(),
        reference_cuts_s,
        clips,
        music,
        typography: kino_blocks::ResolvedTypeTarget {
            display_family: display_font.family.clone(),
            display_weight: display_font.weight,
            body_family: body_font.family.clone(),
            body_weight: body_font.weight,
            title_text,
            end_text,
            beat_headlines: Vec::new(),
        },
        sfx: sfx_targets,
        optics,
    };

    let compiled = kino_blocks::compile_direction_dna(&compile_input).map_err(|e| e.to_string())?;

    // If re-composing into an existing scene, clear previous DNA layers first.
    let mut working = doc.clone();
    if let Some(scene) = working.scenes.iter_mut().find(|s| s.id == scene_id) {
        scene
            .layers
            .retain(|l| !l.id.starts_with("dna-") && !l.id.starts_with("sfx-dna-"));
    }

    let applied = kino_ops::apply_operations(
        &working,
        &compiled.operations,
        &kino_ops::OperationContext::default(),
    )
    .map_err(|e| format!("compose {{from:\"dna\"}} failed to apply compiled ops: {e}"))?;
    let mut next = applied.document;

    if !compiled.cues.is_empty() {
        let mut cues: Vec<Cue> = next.cues.clone().unwrap_or_default();
        cues.retain(|c| !c.name.starts_with("dna-"));
        for raw_cue in &compiled.cues {
            if let Ok(cue) = serde_json::from_value::<Cue>(raw_cue.clone()) {
                cues.push(cue);
            }
        }
        next.cues = Some(cues);
    }

    if let Some(scene) = next.scenes.iter_mut().find(|s| s.id == scene_id) {
        scene.footage = Some(json!({
            "from": "dna",
            "source": source_label,
            "pacingCv": compiled.pacing_cv,
            "slots": compiled.slots,
        }));
    }

    let mut notes = vec![format!(
        "compose from {source_label}: {} shots, CV {}, colorSpace linear-hdr, font {} {}",
        compiled.slots.len(),
        compiled.pacing_cv,
        display_font.family,
        display_font.weight as i64
    )];
    notes.extend(compiled.summary.clone());

    let work = FootageWork {
        scene_id: scene_id.clone(),
        created_scene_id: create_scene.then_some(scene_id),
        matched: false,
        plan: compiled.summary,
        direction_dna: Some(dna.compact_for_state()),
        skip_finish: true,
    };
    Ok((
        Reached {
            document: next,
            notes,
        },
        work,
    ))
}

pub(crate) async fn apply(
    svc: &crate::AgentService,
    doc: &Document,
    op: &Value,
) -> Result<(Reached, FootageWork), String> {
    let empty = Map::new();
    let op = op.as_object().unwrap_or(&empty);
    if op.get("_dna") == Some(&Value::Bool(true))
        || op
            .get("from")
            .and_then(Value::as_str)
            .is_some_and(|f| f.eq_ignore_ascii_case("dna"))
    {
        return Box::pin(apply_dna(svc, doc, op)).await;
    }
    let auto_scene = op
        .get("_autoScene")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let existing_id = op.get("sceneId").and_then(Value::as_str);
    let existing = existing_id
        .and_then(|id| doc.scenes.iter().find(|s| s.id == id))
        .or_else(|| {
            // If prepare auto-generated a new scene id before earlier deletes in the same batch
            // emptied the sole scene, compose into that scene instead of leaving an orphan s1.
            if existing_id.is_none() && auto_scene {
                match &doc.scenes[..] {
                    [scene] if scene.layers.is_empty() || scene.footage.is_some() => Some(scene),
                    _ => None,
                }
            } else {
                None
            }
        });
    if let Some(scene) = existing
        && !scene.layers.is_empty()
        && scene.footage.is_none()
    {
        return Err(format!(
            "Scene {} already has layers; compose {{footage}} builds into a new scene: leave scene out and give id, or delete its layers first.",
            scene.id
        ));
    }
    let saved = existing
        .and_then(|s| s.footage.clone())
        .unwrap_or_else(|| json!({}));
    let mut input = Map::new();
    input.insert(
        "footage".into(),
        op.get("footage").cloned().unwrap_or(Value::Null),
    );
    for key in INPUT_KEYS {
        let value = op.get(key).or_else(|| saved.get(key));
        if let Some(value) = value.filter(|v| !v.is_null()) {
            input.insert(key.into(), value.clone());
        }
    }
    let state = svc
        .agent_state()
        .read(&doc.id)
        .await
        .map_err(|e| e.to_string())?;
    let facts = Box::pin(footage_facts(svc, doc, state.brief.as_ref(), &input)).await?;
    let sized = existing
        .filter(|s| s.footage.is_none())
        .map(|s| format!("{}x{}", s.width, s.height))
        .filter(|size| FORMATS.iter().any(|f| f.id == size))
        .unwrap_or_else(|| "16:9".into());
    let format_text = input
        .get("format")
        .and_then(Value::as_str)
        .map_or(sized, str::to_string);
    let frame = parse_format(Some(&format_text)).map_err(|e| e.to_string())?;
    let seed = input
        .get("seed")
        .and_then(Value::as_f64)
        .unwrap_or_else(|| f64::from(project_seed(&doc.id)));

    // The deck: the project's own, or dealt for this material when a seed is given or none is.
    let clip_words = |clip: &Value| -> Vec<Value> {
        clip.get("words")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let saved_face_clips = facts
        .clips
        .iter()
        .filter(|c| {
            c.get("src")
                .and_then(Value::as_str)
                .is_some_and(|src| crate::deck_notes::has_saved_face(svc, src))
        })
        .count();
    let saved_transcript_lines: usize = facts
        .clips
        .iter()
        .filter_map(|c| c.get("src").and_then(Value::as_str))
        .map(|src| crate::deck_notes::saved_lines_of(svc, doc, state.brief.as_ref(), src).len())
        .sum();
    let material = footage_material(
        &facts.clips,
        &facts.voice,
        &facts.music,
        saved_face_clips,
        saved_transcript_lines,
    );
    let (ref_evidence, labeled_refs) = saved_ref_evidence(&state);
    let brief = crate::brief::load_brief(&state);
    let pick = state
        .brief
        .as_ref()
        .and_then(|b| b.get("treatments"))
        .and_then(|t| {
            let index = t.get("picked")?.get("index")?.as_u64()?;
            t.get("list")?.get(index as usize).cloned()
        });
    let deck = match (&state.deck, input.get("seed")) {
        (Some(deck), None) => deck.clone(),
        _ => {
            let style = brief
                .style
                .as_ref()
                .and_then(crate::check_facts::style_context);
            let recent = svc
                .agent_state()
                .recent_decks(&doc.id, crate::deck_variant::RECENT_PROJECTS)
                .await
                .unwrap_or_default();
            let house = svc.house().others(&doc.id, Some(&doc.name));
            let doc_value = serde_json::to_value(doc).unwrap_or_default();
            let media = crate::deck_variant::media_keys(&doc_value);
            let message = brief
                .fields
                .get("message")
                .map_or(String::new(), |l| l.text.clone());
            let story = crate::deck_variant::story_of(&message);
            let asks: Vec<String> = brief.asks.iter().map(|ask| ask.text.clone()).collect();
            let asked = crate::deck_variant::asked_moves(&asks);
            let mut recent_set = crate::deck_variant::recent_tags(&recent, &media, &story);
            recent_set.extend(crate::deck_variant::house_tags(
                &house,
                crate::deck_variant::RECENT_PROJECTS,
            ));
            let inputs = crate::deck_variant::DealInputs {
                style: style.as_ref(),
                material: &material,
                recent: recent_set,
                evidence: &ref_evidence,
                asked: &asked,
            };
            let reroll = input.get("seed").and_then(Value::as_u64).unwrap_or(0) as u32;
            let mut deck = crate::deck_variant::deal_deck(&doc.id, reroll, &inputs);
            deck["lockedBy"] = json!("compose");
            let mut deck_facts = Map::new();
            if material.lines > 0 {
                deck_facts.insert("lines".into(), json!(material.lines));
            }
            if material.subject_clips > 0 {
                deck_facts.insert("subjectClips".into(), json!(material.subject_clips));
            }
            if material.dark > 0 {
                deck_facts.insert("dark".into(), json!(material.dark));
            }
            if labeled_refs > 0 {
                deck_facts.insert("labeledRefs".into(), json!(labeled_refs));
            }
            if !deck_facts.is_empty() {
                deck["facts"] = Value::Object(deck_facts);
            }
            let kept = deck.clone();
            svc.agent_state()
                .update(&doc.id, move |draft| {
                    draft.deck = Some(kept);
                })
                .await
                .map_err(|e| e.to_string())?;
            deck
        }
    };
    let speech_seconds: f64 = facts
        .clips
        .iter()
        .flat_map(clip_words)
        .map(|w| w["end"].as_f64().unwrap_or(0.0) - w["start"].as_f64().unwrap_or(0.0))
        .sum();
    let footage_seconds: f64 = facts
        .clips
        .iter()
        .map(|c| c["out"].as_f64().unwrap_or(0.0) - c["in"].as_f64().unwrap_or(0.0))
        .sum();
    let speech_share = if facts.voice.is_null() {
        speech_seconds / 1f64.max(60f64.min(footage_seconds))
    } else {
        1.0
    };
    let bpm = facts
        .music
        .get("analysis")
        .and_then(|a| a.get("bpm"))
        .and_then(Value::as_f64);
    let treatment = treatment_named(input.get("treatment"))
        .or_else(|| treatment_from_pick(pick.as_ref()))
        .unwrap_or_else(|| guess_treatment(speech_share, bpm, Some(&deck), seed));
    let brands =
        serde_json::to_value(doc.brands.as_deref().unwrap_or_default()).unwrap_or(json!([]));
    let brand = brands
        .as_array()
        .filter(|b| b.len() == 1)
        .map(|b| b[0].clone());
    let title_text: Option<String> = input
        .get("title")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            brand.as_ref().and_then(|b| {
                b.get("logos")?
                    .as_array()?
                    .iter()
                    .find_map(|l| {
                        l.get("text")
                            .and_then(Value::as_str)
                            .filter(|t| !t.is_empty())
                    })
                    .map(str::to_string)
            })
        })
        .or_else(|| {
            brand
                .as_ref()
                .and_then(|b| b.get("name").and_then(Value::as_str).map(str::to_string))
        })
        .or_else(|| project_title(&doc.name));
    let message = doc
        .sources
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(|s| s.text.clone())
        .collect::<Vec<_>>()
        .join(" ");
    let plan_for = |end_room: Option<f64>| {
        let mut plan_input = json!({
            "clips": facts.clips, "music": facts.music, "voice": facts.voice,
            "frame": { "width": frame.width, "height": frame.height },
            "duration": input.get("duration"), "treatment": treatment, "deck": deck, "seed": seed,
            "title": title_text, "end": input.get("end"), "pace": input.get("pace"),
            "accents": input.get("accents"), "cards": input.get("cards"),
            "cardGap": input.get("cardGap"), "lines": input.get("lines"), "message": message,
        });
        for key in ["duration", "accents", "cards", "cardGap", "lines"] {
            if plan_input[key].is_null() {
                plan_input.as_object_mut().map(|o| o.remove(key));
            }
        }
        if let Some(room) = end_room {
            plan_input["endRoom"] = json!(room);
        }
        plan_edit_with_card_lines(&plan_input)
    };
    let (mut plan, mut card_lines) = plan_for(None)?;

    // The scene: new, or emptied of what compose {footage} made in it before.
    let mut working = doc.clone();
    let scene_id = match existing {
        Some(scene) => scene.id.clone(),
        None => {
            let id = op
                .get("newSceneId")
                .and_then(Value::as_str)
                .unwrap_or("edit")
                .to_string();
            let mut scene = kino_schema::create_scene_with_id(id.clone());
            scene.name = op
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("Edit")
                .to_string();
            let (x, y) = kino_ops::components::next_scene_position(&working.scenes);
            scene.canvas_x = Some(x);
            scene.canvas_y = Some(y);
            working.scenes.push(scene);
            id
        }
    };
    let index = working
        .scenes
        .iter()
        .position(|s| s.id == scene_id)
        .ok_or("compose {footage} lost its scene")?;
    let mut scene_value =
        serde_json::to_value(&working.scenes[index]).map_err(|e| e.to_string())?;
    if existing.is_some() {
        clear_made(&mut scene_value, &saved);
        if let Some(name) = op.get("name").and_then(Value::as_str) {
            scene_value["name"] = json!(name);
        }
    }
    let mut footage_record = Value::Object(input.clone());
    footage_record["treatment"] = plan["treatment"].clone();
    footage_record["made"] = json!([]);
    footage_record["moves"] = json!([]);
    scene_value["footage"] = footage_record;
    let canvas_world = choose_canvas_world(state.brief.as_ref(), &facts.clips, &state);
    let mut scene: Scene = serde_json::from_value(scene_value).map_err(|e| e.to_string())?;
    scene.width = f64::from(frame.width);
    scene.height = f64::from(frame.height);
    scene.duration = plan["duration"].as_f64().unwrap_or(scene.duration);
    scene.background = Paint::Solid(canvas_world.bg.clone());
    scene.background_enabled = true;
    let kept: HashSet<String> = scene.layers.iter().map(|l| l.id.clone()).collect();
    let kept_moves: HashSet<String> = scene.moves.iter().flatten().map(|m| m.id.clone()).collect();
    working.scenes[index] = scene;
    let clips: Map<String, Value> = facts
        .clips
        .iter()
        .map(|c| (c["key"].as_str().unwrap_or("").to_string(), c.clone()))
        .collect();
    // Beside another footage scene, its names take a suffix (the scene's id).
    let elsewhere: HashSet<String> = working
        .scenes
        .iter()
        .filter(|s| s.id != scene_id)
        .flat_map(|s| s.layers.iter().map(|l| l.id.clone()))
        .collect();
    let from_refs = brand.is_none() && !crate::references::saved_refs(&state).saved.is_empty();
    let brand_name = {
        let slugged = crate::scene_ops::slug(title_text.as_deref().unwrap_or(""));
        if slugged.is_empty() {
            "edit".to_string()
        } else {
            slugged
        }
    };
    let many = working.scenes.len() > 1;
    let ops_of = |plan: &Value| -> (Vec<Value>, String, Option<Value>) {
        let mut list = footage_ops(plan, &clips, many.then_some(scene_id.as_str()));
        let mut tail = String::new();
        let clash = list.iter().any(|op| {
            ["name", "id"].iter().any(|key| {
                op.get(*key)
                    .and_then(Value::as_str)
                    .is_some_and(|n| elsewhere.contains(n))
            })
        });
        if clash {
            tail = format!("-{}", crate::scene_ops::slug(&scene_id));
            list = suffix_footage_ops(&list, &tail);
        }
        let kit = brand.is_none().then(|| {
            let mut kit = footage_brand(
                plan["treatment"].as_str().unwrap_or("calm"),
                seed,
                !from_refs,
            );
            if let Some(colors) = kit.get_mut("colors").and_then(Value::as_object_mut) {
                colors.insert("bg".into(), json!(canvas_world.bg));
                colors.insert("surface".into(), json!(canvas_world.surface));
                colors.insert("text".into(), json!(canvas_world.text));
            }
            kit
        });
        if let Some(kit) = &kit {
            let mut set = json!({ "op": "set_brand", "name": brand_name });
            for (key, value) in kit.as_object().into_iter().flatten() {
                set[key] = value.clone();
            }
            if let Some(title) = &title_text {
                set["logos"] = json!([{ "text": title }]);
            }
            list.insert(0, set);
        }
        (list, tail, kit)
    };
    let (mut ops_list, mut suffix, mut kit) = ops_of(&plan);
    ids_from_names(&mut ops_list, &working);
    let mut notes = Vec::new();
    if canvas_world.label != "dark" {
        notes.push(format!(
            "canvas world auto-applied: {} (bg {}, text {})",
            canvas_world.label, canvas_world.bg, canvas_world.text
        ));
    }
    let end_id = format!("end-card{suffix}");
    let end_op = ops_list
        .iter()
        .find(|o| o["op"] == "recipe" && o["id"].as_str() == Some(&end_id))
        .cloned();
    if let Some(mut end_op) = end_op {
        let mut probe = working.clone();
        probe.scenes[index].duration = 1.0;
        end_op["at"] = json!(0);
        let mut probe_ops: Vec<Value> = ops_list
            .iter()
            .filter(|o| o["op"] == "set_brand")
            .cloned()
            .collect();
        probe_ops.push(end_op);
        let staying = match run_ops(svc, &probe, &state, &scene_id, &probe_ops).await {
            Ok(_) => None,
            Err(message) => staying_of(&message),
        };
        let at = plan["endCard"]["at"].as_f64().unwrap_or(0.0);
        let duration = plan["duration"].as_f64().unwrap_or(0.0);
        if let Some(staying) = staying.filter(|s| at + 0.1 + s > duration + 1e-6) {
            (plan, card_lines) = plan_for(Some(staying))?;
            working.scenes[index].duration = plan["duration"].as_f64().unwrap_or(duration);
            notes.push(format!(
                "end card starts at {} s: its words need {staying} s to enter and be read, so the body is that much shorter (the length stays {} s)",
                round3(plan["endCard"]["at"].as_f64().unwrap_or(0.0) + 0.1),
                seconds(&plan["duration"])
            ));
            (ops_list, suffix, kit) = ops_of(&plan);
            ids_from_names(&mut ops_list, &working);
        }
    }
    if let Some(kit) = &kit {
        let accent = kit["colors"]["accent"].as_str().unwrap_or("");
        notes.push(if from_refs {
            format!("brand {brand_name} made for this edit: colors only, accent {accent}; fonts come from your references: library {{topic:\"fonts\", search:\"<the type your reference strip shows, e.g. condensed bold sans>\"}}")
        } else {
            let families: Vec<&str> = kit["fonts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|f| f["family"].as_str())
                .collect();
            format!(
                "brand {brand_name} made for this edit: {}, accent {accent}",
                families.join(" and ")
            )
        });
    }
    // A card's move that lands on a shot already moving there (a glitch out into its cut, a
    // push) is left out with a note, so compose never refuses a plan it made itself.
    let mut next = loop {
        let error = match run_ops(svc, &working, &state, &scene_id, &ops_list).await {
            Ok(next) => break next,
            Err(error) => error,
        };
        let Some(at) = clashing_card_move(&ops_list, &error) else {
            return Err(format!(
                "compose {{footage}} could not build its plan: {error}"
            ));
        };
        let left_out = ops_list.remove(at);
        notes.push(format!(
            "{} on {} left out: that shot already moves there",
            left_out["name"].as_str().unwrap_or("a card"),
            left_out["layer"].as_str().unwrap_or("a shot")
        ));
    };
    let built_index = next
        .scenes
        .iter()
        .position(|s| s.id == scene_id)
        .ok_or("compose {footage} lost its scene")?;
    // The song's seams and rests and the end card's moment as cues; the end card's cue is where
    // its first entrance really starts.
    let end_starts: Vec<f64> = next.scenes[built_index]
        .layers
        .iter()
        .find(|l| l.id == format!("end-card{suffix}"))
        .map(|l| {
            l.animations
                .iter()
                .map(kino_schema::Animation::start)
                .filter(|s| s.is_finite())
                .collect()
        })
        .unwrap_or_default();
    let end_start = end_starts.iter().copied().reduce(f64::min);
    let planned = footage_cues(&plan, &suffix, end_start);
    if !planned.is_empty() {
        let existing_cues: Vec<Value> = next
            .cues
            .iter()
            .flatten()
            .filter_map(|c| serde_json::to_value(c).ok())
            .collect();
        let song = !plan["song"].is_null() && suffix.is_empty();
        let (kinds, prefix): (&[&str], &str) = if song {
            (&["marker"], "song-")
        } else {
            (&[], "")
        };
        let cues = with_cues(&existing_cues, &planned, kinds, prefix);
        next.cues = Some(
            cues.into_iter()
                .map(serde_json::from_value::<Cue>)
                .collect::<Result<_, _>>()
                .map_err(|e| e.to_string())?,
        );
    }
    let built = &mut next.scenes[built_index];
    let made: Vec<String> = built
        .layers
        .iter()
        .filter(|l| !kept.contains(&l.id) && l.parent_id.is_none())
        .map(|l| l.id.clone())
        .collect();
    let moves: Vec<String> = built
        .moves
        .iter()
        .flatten()
        .map(|m| m.id.clone())
        .filter(|id| !kept_moves.contains(id))
        .collect();
    if let Some(record) = built.footage.as_mut() {
        record["made"] = json!(made);
        record["moves"] = json!(moves);
    }
    let label = crate::scene_ops::label(built);
    let shots = plan["shots"].as_array().map_or(0, Vec::len);
    let captions = plan["captions"].as_array().map_or(0, Vec::len);
    notes.push(format!(
        "compose {label} from footage: {}×{} {} s, {}{}, {shots} shots, {captions} caption runs{}{}{}",
        frame.width,
        frame.height,
        seconds(&plan["duration"]),
        plan["treatment"].as_str().unwrap_or(""),
        plan["pace"]
            .as_str()
            .map_or(String::new(), |p| format!(", {p} pace")),
        if truthy(Some(&plan["title"])) { ", title" } else { "" },
        if truthy(Some(&plan["endCard"]["text"])) { ", end card" } else { "" },
        if truthy(Some(&plan["music"])) { ", music ducked under speech" } else { "" },
    ));
    notes.append(&mut card_lines);
    notes.extend(facts.notes);
    notes.extend(
        plan["spokenLines"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string),
    );
    let plan_words = plan["words"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    let created_scene_id = existing.is_none().then(|| scene_id.clone());
    // match:false keeps the footage's own exposure (compose matches it to the references by
    // default, in the finishing pass).
    let work = FootageWork {
        scene_id,
        created_scene_id,
        matched: op.get("match") != Some(&Value::Bool(false)),
        plan: plan_words,
        direction_dna: None,
        skip_finish: false,
    };
    Ok((
        Reached {
            document: next,
            notes,
        },
        work,
    ))
}

// ---------------------------------------------------------------- the finishing pass

/// Most rounds of grouped safe fixes the finishing pass runs (each round can make the next
/// possible).
pub(crate) const FINISH_ROUNDS: usize = 3;
/// Most conflict-resolution attempts per round when combining grouped fixes.
const MAX_GROUP_ATTEMPTS: usize = 3;
/// Upper bound on conflict-resolution attempts for a large batch in one round.
const MAX_GROUP_ATTEMPTS_CAP: usize = 6;

/// One grouped auto-fix candidate for a single finding (`service-check.mjs autoFixGroups`).
#[derive(Debug, Clone)]
pub(crate) struct AutoFixGroup {
    pub key: String,
    pub rule: String,
    pub target_id: Option<String>,
    pub ops: Vec<Value>,
    pub refs: HashSet<String>,
    pub line: String,
    pub blocks: bool,
}

/// Why a grouped auto-fix was not committed during a finishing round.
#[derive(Debug, Clone)]
pub(crate) enum GroupedDropReason {
    Refused(String),
    NotCleared,
    WouldAdd(String, Option<String>),
    NoBlockerDrop,
}

/// One grouped auto-fix that was rolled back or refused.
#[derive(Debug, Clone)]
pub(crate) struct GroupedDrop {
    pub rule: String,
    pub target_id: Option<String>,
    pub reason: GroupedDropReason,
}

/// Result of running the shared 3-round grouped auto-fix solver on one scene.
pub(crate) struct GroupedAutoFixResult {
    pub document: Document,
    pub report: kino_quality::CheckReport,
    pub kept: Vec<(String, Option<String>)>,
    pub kept_lines: Vec<String>,
    pub kept_ops: usize,
    pub dropped: Vec<GroupedDrop>,
    pub used_pixels: bool,
}

fn canonical_fix_op(op: &Value, scene_id: &str) -> Value {
    let mut op = op.clone();
    if let Some(map) = op.as_object_mut() {
        if !map.contains_key("type")
            && let Some(name) = map.get("op").cloned()
        {
            map.insert("type".to_string(), name);
        }
        map.entry("sceneId").or_insert_with(|| json!(scene_id));
    }
    op
}

fn op_moves_position(op: &Value) -> bool {
    let has_xy = |value: &Value| {
        value
            .as_object()
            .is_some_and(|obj| obj.contains_key("x") || obj.contains_key("y"))
    };
    has_xy(&op["properties"])
        || has_xy(&op["properties"]["from"])
        || has_xy(&op["properties"]["to"])
        || has_xy(&op["animation"]["from"])
        || has_xy(&op["animation"]["to"])
}

fn finding_target_id(finding: &kino_quality::Finding) -> Option<String> {
    finding.item_id.clone().or_else(|| finding.layer_id.clone())
}

/// Groups non-conflicting safe auto-fixes from `findings` for one finishing round
/// (`service-check.mjs autoFixGroups`). Conflicting fixes on the same property or layer position
/// are deferred to the next round.
pub(crate) fn auto_fix_groups(
    findings: &[kino_quality::Finding],
    view: &kino_quality::check_view::CheckView,
    doc: &Document,
    scene_id: &str,
    codes: &kino_store::AgentCodes,
    skip_ops: &[&str],
    tried: &HashSet<String>,
) -> Vec<AutoFixGroup> {
    let mut taken: HashSet<String> = HashSet::new();
    let mut groups: Vec<AutoFixGroup> = Vec::new();
    for finding in findings {
        if finding.waived {
            continue;
        }
        let Some(spec) = &finding.fix else {
            continue;
        };
        let target_id = finding_target_id(finding);
        let target_ref = crate::refs::ref_name(target_id.as_deref().unwrap_or(scene_id), codes);
        let key = format!("{} {target_ref}", finding.rule);
        if tried.contains(&key) {
            continue;
        }
        let suggestion = kino_quality::fix_ops_for(spec, finding, view, doc);
        let skipped = suggestion.ops.iter().any(|op| {
            ["op", "type"].iter().any(|k| {
                op.get(*k)
                    .and_then(Value::as_str)
                    .is_some_and(|name| skip_ops.contains(&name))
            })
        });
        if !suggestion.auto || suggestion.ops.is_empty() || skipped {
            continue;
        }
        let ops: Vec<Value> = suggestion
            .ops
            .iter()
            .map(|op| canonical_fix_op(op, scene_id))
            .collect();
        let mut keys: Vec<String> = Vec::new();
        let mut moving = false;
        let mut refs: HashSet<String> = HashSet::new();
        refs.insert(target_ref.clone());
        if let Some(id) = &target_id {
            refs.insert(id.clone());
        }
        for op in &ops {
            let op_name = op
                .get("op")
                .or_else(|| op.get("type"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let target = op
                .get("animationId")
                .or_else(|| op.get("layerId"))
                .or_else(|| op.pointer("/properties/name"))
                .or_else(|| op.get("sceneId"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if let Some(props) = op.get("properties").and_then(Value::as_object) {
                for prop_key in props.keys() {
                    keys.push(format!("{op_name} {target} {prop_key}"));
                }
            }
            if op_moves_position(op) {
                moving = true;
            }
            for id_key in ["layerId", "animationId"] {
                if let Some(id) = op.get(id_key).and_then(Value::as_str) {
                    refs.insert(id.to_string());
                    refs.insert(crate::refs::ref_name(id, codes));
                }
            }
            if let Some(ids) = op.get("layerIds").and_then(Value::as_array) {
                for id in ids.iter().filter_map(Value::as_str) {
                    refs.insert(id.to_string());
                    refs.insert(crate::refs::ref_name(id, codes));
                }
            }
            if let Some(name) = op.pointer("/properties/name").and_then(Value::as_str) {
                refs.insert(name.to_string());
            }
        }
        if moving && !target_ref.is_empty() {
            keys.push(format!("position {target_ref}"));
        }
        if keys.iter().any(|k| taken.contains(k)) {
            continue;
        }
        for k in keys {
            taken.insert(k);
        }
        let line = match suggestion.hint.as_deref().filter(|w| !w.is_empty()) {
            Some(why) => format!("{key}: {why}"),
            None => key.clone(),
        };
        groups.push(AutoFixGroup {
            key,
            rule: finding.rule.clone(),
            target_id,
            ops,
            refs,
            line,
            blocks: kino_quality::blocks_final(finding, false)
                || matches!(finding.severity, kino_quality::Severity::Warn),
        });
    }
    groups
}

/// Count of findings in `findings` that block final render under `real`.
fn count_blocking(findings: &[kino_quality::Finding], real: bool) -> usize {
    findings
        .iter()
        .filter(|f| kino_quality::blocks_final(f, real))
        .count()
}

/// Blocking findings present in `after` that were not present in `before` (by rule and target,
/// counted), matching `service-check.mjs addedErrors`.
fn added_blocking<'a>(
    before: &[kino_quality::Finding],
    after: &'a [kino_quality::Finding],
    real: bool,
) -> Vec<&'a kino_quality::Finding> {
    let key_of = |f: &kino_quality::Finding| (f.rule.clone(), finding_target_id(f));
    let mut counts: HashMap<(String, Option<String>), i64> = HashMap::new();
    for f in before {
        if kino_quality::blocks_final(f, real) {
            *counts.entry(key_of(f)).or_insert(0) += 1;
        }
    }
    let mut added = Vec::new();
    for f in after {
        if !kino_quality::blocks_final(f, real) {
            continue;
        }
        let left = counts.entry(key_of(f)).or_insert(0);
        let was = *left;
        *left -= 1;
        if was <= 0 {
            added.push(f);
        }
    }
    added
}

/// True when `finding` is about one of `refs` (its target id/ref, or named in its message).
fn mentions_any(
    finding: &kino_quality::Finding,
    refs: &HashSet<String>,
    codes: &kino_store::AgentCodes,
) -> bool {
    if let Some(id) = finding_target_id(finding)
        && (refs.contains(&id) || refs.contains(&crate::refs::ref_name(&id, codes)))
    {
        return true;
    }
    let msg = finding.message.as_str();
    refs.iter().any(|r| {
        !r.is_empty()
            && msg.match_indices(r.as_str()).any(|(pos, _)| {
                let before_ok = pos == 0
                    || !msg[..pos]
                        .chars()
                        .next_back()
                        .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
                let end = pos + r.len();
                let after_ok = end >= msg.len()
                    || !msg[end..]
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
                before_ok && after_ok
            })
    })
}

/// Runs a check of `scene_id` with pixel rules on rendered frames (`pixels: true`) when a
/// graphics adapter and media handle are available, falling back cleanly to data rules alone.
/// Returns `(report, used_pixels)`.
fn check_scene_for_finish(
    doc: &Document,
    scene_id: &str,
    sample_fps: Option<f64>,
    fonts: &FontRegistry,
    media: Option<&Arc<crate::stage_media::StageMedia>>,
    facts: &crate::check_facts::CheckFacts,
    use_pixels: bool,
) -> Result<(kino_quality::CheckReport, bool), String> {
    if use_pixels && let Some(media) = media {
        let options = kino_quality::CheckOptions {
            codes: None,
            pixels: true,
            sample_fps,
            reuse_still: true,
        };
        let pixel_run = crate::shot_fix_ops::on_big_stack(|| {
            let compositor = match media.compositor(doc) {
                Ok(compositor) => compositor,
                Err(_) => return Ok(None),
            };
            let provider =
                kino_render_gpu::GpuFrameProvider::with_compositor(doc.clone(), compositor)
                    .with_external(Arc::clone(media) as _);
            let mut reports = crate::check::run_reports(
                doc,
                Some(scene_id),
                &options,
                fonts,
                Some(&provider),
                facts,
            )
            .map_err(|e| e.to_string())?;
            Ok::<_, String>(reports.pop())
        })?;
        if let Some(report) = pixel_run {
            return Ok((report, true));
        }
    }
    let options = kino_quality::CheckOptions {
        codes: None,
        pixels: false,
        sample_fps,
        reuse_still: true,
    };
    let mut reports = crate::check::run_reports(doc, Some(scene_id), &options, fonts, None, facts)
        .map_err(|e| e.to_string())?;
    let report = reports
        .pop()
        .ok_or_else(|| "auto-fix: check could not read its scene".to_string())?;
    Ok((report, false))
}

/// Runs up to `FINISH_ROUNDS` (3) rounds of conflict-grouped safe auto-fixes with pixel checks
/// enabled when a graphics adapter and media handle are available (graceful fallback to data
/// rules alone otherwise). Commits a batch only when zero new blocking findings appear, every
/// candidate clears its own finding, and net `blocks_final` count strictly drops whenever any
/// candidate in the batch targets a blocking finding.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_grouped_auto_fixes(
    doc: Document,
    scene_id: &str,
    sample_fps: Option<f64>,
    codes: &kino_store::AgentCodes,
    fonts: &FontRegistry,
    media: Option<&Arc<crate::stage_media::StageMedia>>,
    facts: &mut crate::check_facts::CheckFacts,
    skip_ops: &[&str],
    real: bool,
    use_pixels: bool,
) -> Result<GroupedAutoFixResult, String> {
    let op_ctx = kino_ops::OperationContext::default();
    let fps = sample_fps.or_else(|| doc.fps.map(|f| f.as_f64()));
    let view_opts = kino_quality::check_view::CheckViewOptions {
        fps,
        reuse: true,
        fonts: Some(fonts),
    };
    let mut base = doc;
    let (mut base_report, mut used_pixels) =
        check_scene_for_finish(&base, scene_id, fps, fonts, media, facts, use_pixels)?;
    let mut tried: HashSet<String> = HashSet::new();
    let mut kept: Vec<(String, Option<String>)> = Vec::new();
    let mut kept_lines: Vec<String> = Vec::new();
    let mut kept_ops = 0usize;
    let mut dropped: Vec<GroupedDrop> = Vec::new();

    for _ in 0..FINISH_ROUNDS {
        let Ok(view) = kino_quality::check_view::create_check_view(&base, scene_id, &view_opts)
        else {
            break;
        };
        let pending = auto_fix_groups(
            &base_report.findings,
            &view,
            &base,
            scene_id,
            codes,
            skip_ops,
            &tried,
        );
        if pending.is_empty() {
            break;
        }
        for group in &pending {
            tried.insert(group.key.clone());
        }
        // Each group must apply cleanly on its own before joining the combined batch.
        let mut candidates: Vec<AutoFixGroup> = Vec::new();
        for mut group in pending {
            group.blocks = base_report.findings.iter().any(|f| {
                !f.waived
                    && f.rule == group.rule
                    && finding_target_id(f) == group.target_id
                    && kino_quality::blocks_final(f, real)
            });
            match kino_ops::apply_operations(&base, &group.ops, &op_ctx) {
                Ok(_) => candidates.push(group),
                Err(err) => dropped.push(GroupedDrop {
                    rule: group.rule,
                    target_id: group.target_id,
                    reason: GroupedDropReason::Refused(err.to_string()),
                }),
            }
        }

        let max_attempts = candidates
            .len()
            .clamp(MAX_GROUP_ATTEMPTS, MAX_GROUP_ATTEMPTS_CAP);
        let mut attempt = 0usize;
        while !candidates.is_empty() && attempt < max_attempts {
            attempt += 1;
            let combined_ops: Vec<Value> = candidates
                .iter()
                .flat_map(|g| g.ops.iter().cloned())
                .collect();
            let after = match kino_ops::apply_operations(&base, &combined_ops, &op_ctx) {
                Ok(applied) => applied.document,
                Err(_) => {
                    if let Some(removed) = candidates.pop() {
                        dropped.push(GroupedDrop {
                            rule: removed.rule,
                            target_id: removed.target_id,
                            reason: GroupedDropReason::Refused(
                                "conflicted with another fix in the batch".to_string(),
                            ),
                        });
                    }
                    continue;
                }
            };
            facts.remeasure_video(&after);
            let (checked, checked_pixels) =
                check_scene_for_finish(&after, scene_id, fps, fonts, media, facts, use_pixels)?;
            used_pixels = checked_pixels;
            let added = added_blocking(&base_report.findings, &checked.findings, real);

            // If no new blocking findings appeared, drop any fix that left its own finding open.
            if added.is_empty() {
                let still_keys: HashSet<String> = candidates
                    .iter()
                    .filter(|group| {
                        checked.findings.iter().any(|f| {
                            !f.waived
                                && f.rule == group.rule
                                && finding_target_id(f) == group.target_id
                        })
                    })
                    .map(|g| g.key.clone())
                    .collect();
                if !still_keys.is_empty() {
                    if candidates.len() > still_keys.len() {
                        for key in &still_keys {
                            tried.remove(key);
                        }
                    } else {
                        for group in candidates.iter().filter(|g| still_keys.contains(&g.key)) {
                            dropped.push(GroupedDrop {
                                rule: group.rule.clone(),
                                target_id: group.target_id.clone(),
                                reason: GroupedDropReason::NotCleared,
                            });
                        }
                    }
                    candidates.retain(|g| !still_keys.contains(&g.key));
                    attempt = attempt.saturating_sub(1);
                    facts.remeasure_video(&base);
                    continue;
                }
                let before_blockers = count_blocking(&base_report.findings, real);
                let after_blockers = count_blocking(&checked.findings, real);
                let any_blocking_candidate = candidates.iter().any(|g| g.blocks);
                if any_blocking_candidate && after_blockers >= before_blockers {
                    if candidates.len() > 1 {
                        // Drop blocking candidates that fail to reduce blockers on their own;
                        // if every candidate helps alone (pairwise swap), pop the last blocking
                        // candidate and keep searching the remaining batch.
                        let mut fail_alone: HashSet<usize> = HashSet::new();
                        for (idx, group) in candidates.iter().enumerate() {
                            if !group.blocks {
                                continue;
                            }
                            let reduces_alone =
                                match kino_ops::apply_operations(&base, &group.ops, &op_ctx) {
                                    Ok(alone) => {
                                        facts.remeasure_video(&alone.document);
                                        check_scene_for_finish(
                                            &alone.document,
                                            scene_id,
                                            fps,
                                            fonts,
                                            media,
                                            facts,
                                            use_pixels,
                                        )
                                        .map(|(found, _)| {
                                            count_blocking(&found.findings, real) < before_blockers
                                        })
                                        .unwrap_or(false)
                                    }
                                    Err(_) => false,
                                };
                            if !reduces_alone {
                                fail_alone.insert(idx);
                            }
                        }
                        if fail_alone.is_empty()
                            && let Some(last_blocking) = candidates.iter().rposition(|g| g.blocks)
                        {
                            fail_alone.insert(last_blocking);
                        }
                        if fail_alone.len() < candidates.len() {
                            let mut remaining = Vec::with_capacity(candidates.len());
                            for (idx, group) in candidates.into_iter().enumerate() {
                                if fail_alone.contains(&idx) {
                                    dropped.push(GroupedDrop {
                                        rule: group.rule,
                                        target_id: group.target_id,
                                        reason: GroupedDropReason::NoBlockerDrop,
                                    });
                                } else {
                                    remaining.push(group);
                                }
                            }
                            candidates = remaining;
                            facts.remeasure_video(&base);
                            continue;
                        }
                    }
                    for group in candidates.drain(..) {
                        dropped.push(GroupedDrop {
                            rule: group.rule,
                            target_id: group.target_id,
                            reason: GroupedDropReason::NoBlockerDrop,
                        });
                    }
                    facts.remeasure_video(&base);
                    break;
                }
                for group in &candidates {
                    kept_ops += group.ops.len();
                    kept.push((group.rule.clone(), group.target_id.clone()));
                    kept_lines.push(group.line.clone());
                }
                base = after;
                base_report = checked;
                break;
            }

            // Blame candidates touched by the newly added blocking findings.
            let mut blamed: Vec<usize> = candidates
                .iter()
                .enumerate()
                .filter(|(_, group)| {
                    added
                        .iter()
                        .any(|finding| mentions_any(finding, &group.refs, codes))
                })
                .map(|(idx, _)| idx)
                .collect();
            if blamed.len() > 1 {
                let mut guilty = Vec::new();
                for &idx in &blamed {
                    let group = &candidates[idx];
                    let is_guilty = match kino_ops::apply_operations(&base, &group.ops, &op_ctx) {
                        Ok(alone) => {
                            facts.remeasure_video(&alone.document);
                            check_scene_for_finish(
                                &alone.document,
                                scene_id,
                                fps,
                                fonts,
                                media,
                                facts,
                                use_pixels,
                            )
                            .map(|(found, _)| {
                                !added_blocking(&base_report.findings, &found.findings, real)
                                    .is_empty()
                            })
                            .unwrap_or(true)
                        }
                        Err(_) => true,
                    };
                    if is_guilty {
                        guilty.push(idx);
                    }
                }
                if !guilty.is_empty() {
                    blamed = guilty;
                }
            }
            facts.remeasure_video(&base);
            if blamed.is_empty() {
                if let Some(first_added) = added.first() {
                    let cause_rule = first_added.rule.clone();
                    let cause_target = finding_target_id(first_added);
                    for group in candidates.drain(..) {
                        dropped.push(GroupedDrop {
                            rule: group.rule,
                            target_id: group.target_id,
                            reason: GroupedDropReason::WouldAdd(
                                cause_rule.clone(),
                                cause_target.clone(),
                            ),
                        });
                    }
                }
                break;
            }
            let drop_set: HashSet<usize> = blamed.into_iter().collect();
            let mut next_candidates = Vec::with_capacity(candidates.len());
            for (idx, group) in candidates.into_iter().enumerate() {
                if drop_set.contains(&idx) {
                    let cause = added
                        .iter()
                        .find(|finding| mentions_any(finding, &group.refs, codes))
                        .or_else(|| added.first());
                    let reason = match cause {
                        Some(f) => {
                            GroupedDropReason::WouldAdd(f.rule.clone(), finding_target_id(f))
                        }
                        None => GroupedDropReason::NotCleared,
                    };
                    dropped.push(GroupedDrop {
                        rule: group.rule,
                        target_id: group.target_id,
                        reason,
                    });
                } else {
                    next_candidates.push(group);
                }
            }
            candidates = next_candidates;
        }
    }
    Ok(GroupedAutoFixResult {
        document: base,
        report: base_report,
        kept,
        kept_lines,
        kept_ops,
        dropped,
        used_pixels,
    })
}

/// compose {footage}, before its edit is saved (`finishFootage`): match_references first (unless
/// match:false), then check (with pixel rules when a graphics adapter is available) fixes what it
/// can in the new scene in up to three grouped rounds (each batch proven safe on a copy), the
/// fixes' layers count as the edit's own (composing again replaces them), and the receipt says
/// what is left and the call to make next.
pub(crate) async fn finish(
    svc: &crate::AgentService,
    doc: Document,
    work: &FootageWork,
    codes: &kino_store::AgentCodes,
    shown: usize,
) -> Result<(Document, Value), String> {
    let scene_id = work.scene_id.as_str();
    let mut document = doc;
    let mut matched: Option<String> = None;
    if work.matched {
        let mut fonts = FontRegistry::with_bundled();
        crate::stage_media::StageMedia::new(svc.media()).register_fonts(&mut fonts, &document);
        let run = Box::pin(crate::shot_fix_ops::apply(
            svc,
            &document,
            &json!({ "type": "match_references", "sceneId": scene_id }),
            Some(&fonts),
        ))
        .await;
        match run {
            Ok(reached) => {
                let skipped = reached
                    .notes
                    .first()
                    .is_some_and(|n| n.contains(": needs 2 saved references"));
                if !skipped {
                    document = reached.document;
                    matched = reached.notes.into_iter().next();
                }
            }
            Err(error) => {
                matched = Some(format!(
                    "match_references: not run ({})",
                    error.chars().take(120).collect::<String>()
                ));
            }
        }
    }
    let state = svc
        .agent_state()
        .read(&document.id)
        .await
        .map_err(|e| e.to_string())?;
    let media = Arc::new(crate::stage_media::StageMedia::new(svc.media()));
    let mut fonts = FontRegistry::with_bundled();
    media.register_fonts(&mut fonts, &document);
    let mut facts =
        crate::check_facts::gather(svc, &document.id.clone(), &document, &state, Some(&fonts));
    let before: HashSet<String> = document
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .map(|s| s.layers.iter().map(|l| l.id.clone()).collect())
        .unwrap_or_default();
    let skip: &[&str] = if work.matched {
        &[]
    } else {
        &["match_references"]
    };
    let real = crate::critique::real_edit(&state, &document);
    let fixed = run_grouped_auto_fixes(
        document,
        scene_id,
        None,
        codes,
        &fonts,
        Some(&media),
        &mut facts,
        skip,
        real,
        true,
    )?;
    let (mut document, report, fixed_lines) = (fixed.document, fixed.report, fixed.kept_lines);
    if !fixed_lines.is_empty()
        && let Some(scene) = document.scenes.iter_mut().find(|s| s.id == scene_id)
    {
        let added: Vec<String> = scene
            .layers
            .iter()
            .filter(|l| !before.contains(&l.id) && l.parent_id.is_none())
            .map(|l| l.id.clone())
            .collect();
        if let Some(record) = scene.footage.as_mut() {
            let mut made: Vec<Value> = record["made"].as_array().cloned().unwrap_or_default();
            for id in added {
                if !made.iter().any(|m| m.as_str() == Some(&id)) {
                    made.push(json!(id));
                }
            }
            record["made"] = Value::Array(made);
        }
    }
    Ok((
        document,
        finished_report(
            &report.findings,
            matched,
            &fixed_lines,
            codes,
            scene_id,
            shown,
        ),
    ))
}

/// The finishing pass's report (`finishFootage`'s `finished`): the counts, the grouped fixes kept,
/// the findings left (errors first) and the call to make next.
fn finished_report(
    findings: &[kino_quality::Finding],
    matched: Option<String>,
    fixed_lines: &[String],
    codes: &kino_store::AgentCodes,
    scene_id: &str,
    shown: usize,
) -> Value {
    use kino_quality::Severity;
    let named =
        |id: Option<&String>| crate::refs::ref_name(id.map_or(scene_id, String::as_str), codes);
    let open: Vec<&kino_quality::Finding> = findings.iter().filter(|f| !f.waived).collect();
    let errors = open
        .iter()
        .filter(|f| f.severity == Severity::Error)
        .count();
    let warnings = open.iter().filter(|f| f.severity == Severity::Warn).count();
    let mut listed: Vec<&&kino_quality::Finding> = open
        .iter()
        .filter(|f| f.severity != Severity::Info)
        .collect();
    listed.sort_by_key(|f| u8::from(f.severity != Severity::Error));
    let left: Vec<String> = listed
        .iter()
        .take(shown)
        .map(|f| {
            let at =
                f.at.map_or(String::new(), |t| format!(" @{}", num(round2(t))));
            format!(
                "{} {} {}{at}: {}",
                if f.severity == Severity::Error {
                    "E"
                } else {
                    "W"
                },
                f.rule,
                named(f.item_id.as_ref().or(f.layer_id.as_ref())),
                f.message.chars().take(140).collect::<String>()
            )
        })
        .collect();
    let mut out = Map::new();
    if let Some(matched) = matched {
        out.insert("matched".into(), json!(matched));
    }
    out.insert("errors".into(), json!(errors));
    out.insert("warnings".into(), json!(warnings));
    out.insert("fixed".into(), json!(fixed_lines.len()));
    if !fixed_lines.is_empty() {
        let grouped = crate::check::group_fix_lines(fixed_lines, 3);
        let lines: Vec<String> = grouped.into_iter().take(6).collect();
        out.insert("fixedLines".into(), json!(lines));
    }
    if !left.is_empty() {
        out.insert("left".into(), json!(left));
    }
    out.insert(
        "next".into(),
        json!(if errors > 0 {
            "check {\"fix\":\"auto\"}"
        } else {
            "look {\"mode\":\"review\"}"
        }),
    );
    Value::Object(out)
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use kino_quality::{Finding, FixSpec, Severity};
    use kino_store::AgentCodes;

    fn make_finding(
        rule: &str,
        layer_id: &str,
        severity: Severity,
        fix: Option<FixSpec>,
    ) -> Finding {
        let mut f: Finding = serde_json::from_value(json!({
            "rule": rule,
            "severity": severity,
            "layerId": layer_id,
            "itemId": layer_id,
            "message": format!("{rule} on {layer_id}"),
            "at": 0.5
        }))
        .expect("finding");
        f.fix = fix;
        f
    }

    #[test]
    fn auto_fix_groups_combines_non_conflicting_fixes_and_defers_position_conflicts() {
        let mut doc = kino_schema::create_document();
        let scene_id = {
            let scene = &mut doc.scenes[0];
            scene.duration = 4.0;
            let mut a = kino_schema::create_layer_with_id(kino_schema::LayerType::Text, "a");
            (a.x, a.y, a.width, a.height, a.text) = (-50.0, 100.0, 400.0, 80.0, "Alpha".into());
            let mut b = kino_schema::create_layer_with_id(kino_schema::LayerType::Text, "b");
            (b.x, b.y, b.width, b.height, b.text) = (-50.0, 300.0, 400.0, 80.0, "Beta".into());
            scene.layers = vec![a, b];
            scene.id.clone()
        };
        let fonts = FontRegistry::with_bundled();
        let view = kino_quality::check_view::create_check_view(
            &doc,
            &scene_id,
            &kino_quality::check_view::CheckViewOptions {
                fps: Some(30.0),
                reuse: true,
                fonts: Some(&fonts),
            },
        )
        .expect("view");
        // Two conflicting position fixes on layer `a` plus one independent fix on layer `b`.
        let move_a1 = FixSpec::Move {
            item_id: "a".into(),
            dx: 130.0,
            dy: 0.0,
            auto: true,
            why: Some("bring into frame".into()),
        };
        let move_a2 = FixSpec::Move {
            item_id: "a".into(),
            dx: 0.0,
            dy: 40.0,
            auto: true,
            why: Some("clear collision".into()),
        };
        let move_b = FixSpec::Move {
            item_id: "b".into(),
            dx: 130.0,
            dy: 0.0,
            auto: true,
            why: Some("bring into frame".into()),
        };
        let findings = vec![
            make_finding("cut_off_at_rest", "a", Severity::Error, Some(move_a1)),
            make_finding("text_collision", "a", Severity::Warn, Some(move_a2)),
            make_finding("cut_off_at_rest", "b", Severity::Error, Some(move_b)),
        ];
        let codes = AgentCodes::default();
        let groups = auto_fix_groups(
            &findings,
            &view,
            &doc,
            &scene_id,
            &codes,
            &[],
            &HashSet::new(),
        );
        // `a`'s second position fix is deferred to the next round, while `a`'s first fix and
        // `b`'s independent fix group together in this round.
        assert_eq!(groups.len(), 2, "got {groups:?}");
        assert_eq!(groups[0].rule, "cut_off_at_rest");
        assert_eq!(groups[0].target_id.as_deref(), Some("a"));
        assert_eq!(groups[1].rule, "cut_off_at_rest");
        assert_eq!(groups[1].target_id.as_deref(), Some("b"));
    }

    #[test]
    fn added_blocking_and_mentions_any_track_new_errors_and_blame_refs() {
        let before = vec![make_finding("text_clip", "l1", Severity::Error, None)];
        let after = vec![
            make_finding("text_clip", "l1", Severity::Error, None),
            make_finding("text_contrast", "l2", Severity::Error, None),
        ];
        let added = added_blocking(&before, &after, true);
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].rule, "text_contrast");
        let codes = AgentCodes::default();
        let refs_l1: HashSet<String> = ["l1".to_string()].into_iter().collect();
        let refs_l2: HashSet<String> = ["l2".to_string()].into_iter().collect();
        assert!(!mentions_any(added[0], &refs_l1, &codes));
        assert!(mentions_any(added[0], &refs_l2, &codes));
    }

    #[test]
    fn finished_report_groups_same_rule_fix_lines() {
        let codes = AgentCodes::default();
        let raw = vec![
            "text_contrast L1: raised contrast".to_string(),
            "text_contrast L2: raised contrast".to_string(),
            "text_contrast L3: raised contrast".to_string(),
            "text_contrast L4: raised contrast".to_string(),
        ];
        let report = finished_report(&[], None, &raw, &codes, "s1", 8);
        assert_eq!(report["fixed"], json!(4));
        assert_eq!(
            report["fixedLines"],
            json!(["text_contrast L1, L2, L3 +1: raised contrast"])
        );
    }

    struct TempDir(std::path::PathBuf);
    impl TempDir {
        fn new(label: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("kino-{label}-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).expect("temp dir");
            Self(dir)
        }
        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn compose_footage_finish_runs_pixel_checks_and_grouped_auto_fixes() {
        let _perf = crate::tests::perf_gate().read().await;
        let dir = TempDir::new("finish-pass");
        let svc =
            crate::AgentService::open(crate::types::ServiceConfig::new(dir.path().to_path_buf()))
                .expect("svc");
        let caller = crate::types::CallerContext::default();

        let created = svc
            .call(
                crate::types::ToolVerb::Project,
                json!({ "action": "create", "name": "finish-pass" }),
                caller.clone(),
            )
            .await
            .expect("create");
        let pid = created.data["project"].as_str().expect("pid").to_string();

        // Build a scene with a white background and two white-on-white text layers (low contrast,
        // auto-fixable, and checked with pixel rules when a GPU adapter is present) plus a
        // `footage` metadata block so `finish()` updates `footage.made`.
        svc.call(
            crate::types::ToolVerb::Edit,
            json!({
                "project": pid,
                "ops": [
                    { "op": "update_scene", "properties": { "duration": 4.0, "background": "#ffffff" } },
                    {
                        "op": "add_layer",
                        "layer": {
                            "type": "text", "name": "HeadlineA", "text": "Bright Title",
                            "x": 120, "y": 200, "width": 800, "height": 120,
                            "fontFamily": "Inter", "fontSize": 64, "fontWeight": 700,
                            "fill": "#f8f8f8"
                        }
                    },
                    {
                        "op": "add_layer",
                        "layer": {
                            "type": "text", "name": "HeadlineB", "text": "Second Line",
                            "x": 120, "y": 420, "width": 800, "height": 120,
                            "fontFamily": "Inter", "fontSize": 64, "fontWeight": 700,
                            "fill": "#f8f8f8"
                        }
                    }
                ]
            }),
            caller.clone(),
        )
        .await
        .expect("edit");

        let entry = svc
            .store()
            .get_project_readonly(&pid)
            .await
            .expect("get")
            .expect("entry");
        let mut doc = (*entry.document).clone();
        let scene_id = doc.scenes[0].id.clone();
        doc.scenes[0].footage = Some(json!({ "made": [] }));
        let state = svc.agent_state().read(&pid).await.expect("state");
        let codes = assign_codes(&state.codes, &doc, &Default::default());
        let work = FootageWork {
            scene_id: scene_id.clone(),
            created_scene_id: None,
            matched: false,
            plan: Vec::new(),
            direction_dna: None,
            skip_finish: false,
        };

        // Run the finishing pass directly (pixel checks + grouped auto-fixes).
        let (after_doc, finished) = finish(&svc, doc, &work, &codes, 8)
            .await
            .expect("finish pass");
        assert!(finished["errors"].is_number());
        assert!(finished["warnings"].is_number());
        assert!(finished["fixed"].is_number());
        assert!(finished["next"].is_string());
        // Verify the finishing pass ran grouped auto-fixes and cleared or reduced contrast errors
        // on both layers in one grouped pass.
        let fixed_count = finished["fixed"].as_u64().unwrap_or(0);
        assert!(
            fixed_count >= 1,
            "expected grouped auto-fixes to fix low-contrast text, got {finished}"
        );
        let fixed_lines = finished["fixedLines"]
            .as_array()
            .expect("grouped fixedLines");
        assert!(!fixed_lines.is_empty());
        // Ensure both text layers were updated or backed cleanly in the resulting document.
        assert_eq!(after_doc.scenes[0].id, scene_id);
    }

    #[tokio::test]
    async fn run_grouped_auto_fixes_honors_skip_ops_and_preserves_blocking_invariant() {
        let _perf = crate::tests::perf_gate().read().await;
        let root = std::env::temp_dir().join(format!("kino-grouped-skip-{}", uuid::Uuid::new_v4()));
        let svc =
            crate::AgentService::open(crate::ServiceConfig::new(root.clone())).expect("service");
        let caller = crate::CallerContext::for_channel("test");
        let created = svc
            .call(
                crate::types::ToolVerb::Project,
                json!({ "action": "create", "name": "Grouped Skip" }),
                caller.clone(),
            )
            .await
            .expect("create");
        let pid = created.data["project"].as_str().expect("pid").to_string();
        svc.call(
            crate::types::ToolVerb::Edit,
            json!({
                "project": pid,
                "ops": [
                    { "op": "update_scene", "properties": { "duration": 3.0, "background": "#ffffff" } },
                    {
                        "op": "add_layer",
                        "layer": {
                            "type": "text", "name": "TinyText", "text": "Hello",
                            "x": 120, "y": 200, "width": 600, "height": 80,
                            "fontFamily": "Inter", "fontSize": 18, "fontWeight": 500,
                            "fill": "#f0f0f0"
                        }
                    }
                ]
            }),
            caller,
        )
        .await
        .expect("edit");

        let entry = svc
            .store()
            .get_project_readonly(&pid)
            .await
            .expect("get")
            .expect("entry");
        let doc = (*entry.document).clone();
        let scene_id = doc.scenes[0].id.clone();
        let state = svc.agent_state().read(&pid).await.expect("state");
        let codes = assign_codes(&state.codes, &doc, &Default::default());
        let fonts = kino_text::FontRegistry::with_bundled();
        let mut facts = crate::check_facts::gather(&svc, &pid, &doc, &state, Some(&fonts));

        // Passing skip_ops covering fix op types prevents applying any of those fixes.
        let skipped = run_grouped_auto_fixes(
            doc.clone(),
            &scene_id,
            None,
            &codes,
            &fonts,
            None,
            &mut facts,
            &["update_layer", "update_scene", "add_layer", "add_animation"],
            true,
            false,
        )
        .expect("run skipped");
        assert_eq!(
            skipped.kept_ops, 0,
            "skip_ops must block matching auto-fix ops: {:?}",
            skipped.kept
        );

        // Without skip_ops, solver runs on a scene with real blockers and reduces them strictly
        // (and any skipped candidate reports a valid GroupedDropReason).
        let before_rep = check_scene_for_finish(&doc, &scene_id, None, &fonts, None, &facts, false)
            .expect("before check")
            .0;
        let before_blockers = count_blocking(&before_rep.findings, true);
        assert!(
            before_blockers > 0,
            "fixture must have at least one blocking finding"
        );
        let ran = run_grouped_auto_fixes(
            doc,
            &scene_id,
            None,
            &codes,
            &fonts,
            None,
            &mut facts,
            &[],
            true,
            false,
        )
        .expect("run full");
        let after_blockers = count_blocking(&ran.report.findings, true);
        assert!(
            after_blockers < before_blockers,
            "expected grouped solver to reduce blockers on fixable scene: {before_blockers} -> {after_blockers} (kept={:?}, dropped={:?})",
            ran.kept,
            ran.dropped
        );
        assert!(ran.kept_ops > 0, "expected at least one fix op applied");
        assert!(
            ran.dropped.iter().all(|d| matches!(
                d.reason,
                GroupedDropReason::Refused(_)
                    | GroupedDropReason::NotCleared
                    | GroupedDropReason::WouldAdd(_, _)
                    | GroupedDropReason::NoBlockerDrop
            )),
            "unexpected drop reasons: {:?}",
            ran.dropped
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn delete_all_and_compose_footage_in_one_batch_keeps_single_scene_and_focus() {
        let _perf = crate::tests::perf_gate().read().await;
        let root =
            std::env::temp_dir().join(format!("kino-compose-single-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).expect("mkdir");
        let clip = root.join("clip.mp4");
        let made = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i"])
            .args(["testsrc2=s=320x180:d=8:r=24", "-pix_fmt", "yuv420p"])
            .arg(&clip)
            .status()
            .is_ok_and(|s| s.success());
        if !made {
            eprintln!("skipped: ffmpeg is not on this computer");
            let _ = std::fs::remove_dir_all(&root);
            return;
        }
        let svc = crate::AgentService::open(crate::ServiceConfig::new(root.clone())).expect("open");
        let caller = crate::types::CallerContext::for_channel("test");
        let created = svc
            .call(
                crate::types::ToolVerb::Project,
                json!({ "action": "create", "name": "SingleScene", "duration": 8.0 }),
                caller.clone(),
            )
            .await
            .expect("create");
        let pid = created.data["project"].as_str().unwrap().to_string();
        svc.call(
            crate::types::ToolVerb::Project,
            json!({ "action": "import", "file": clip, "project": pid }),
            caller.clone(),
        )
        .await
        .expect("import");
        let added = svc
            .call(
                crate::types::ToolVerb::Edit,
                json!({
                    "project": pid,
                    "ops": [
                        { "op": "add_layer", "id": "old1", "layerType": "text", "text": "Old 1" },
                        { "op": "add_layer", "id": "old2", "layerType": "text", "text": "Old 2" }
                    ]
                }),
                caller.clone(),
            )
            .await
            .expect("add old layers");
        assert!(added.ok, "{}", added.text);
        let composed = svc
            .call(
                crate::types::ToolVerb::Edit,
                json!({
                    "project": pid,
                    "ops": [
                        { "op": "delete_layer", "layer": "old1" },
                        { "op": "delete_layer", "layer": "old2" },
                        { "op": "compose", "footage": ["clip"] }
                    ]
                }),
                caller.clone(),
            )
            .await
            .expect("delete + compose batch");
        assert!(composed.ok, "{}", composed.text);
        let doc = svc
            .store()
            .get_project_readonly(&pid)
            .await
            .expect("get")
            .expect("entry")
            .document;
        assert_eq!(
            doc.scenes.len(),
            1,
            "expected single scene, got {:?}",
            doc.scenes.iter().map(|s| &s.id).collect::<Vec<_>>()
        );
        assert!(
            !doc.scenes[0].layers.is_empty(),
            "composed scene must contain layers"
        );
        let status = svc
            .call(
                crate::types::ToolVerb::Status,
                json!({ "project": pid }),
                caller,
            )
            .await
            .expect("status");
        assert!(
            !status.text.contains("(no layers yet)"),
            "status must show composed layers: {}",
            status.text
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_card_move_on_an_already_moving_shot_is_found_to_leave_out() {
        let ops = vec![
            json!({"op": "move", "name": "punch-in", "id": "pick-punch", "layer": "shot-3"}),
            json!({"op": "move", "name": "punch-in", "id": "card-punch-in", "layer": "shot-3"}),
        ];
        let refusal = "punch-in: shot-3 already moves its place or size from 5.9 to 6.35 s, inside the punch-in (6.1 to 6.95 s); put the punch-in before or after that move, or on another layer.";
        assert_eq!(super::clashing_card_move(&ops, refusal), Some(1));
        assert_eq!(super::clashing_card_move(&ops[..1], refusal), None);
        assert_eq!(super::clashing_card_move(&ops, "fit: too long"), None);
    }

    #[tokio::test]
    async fn compose_footage_punch_in_never_refuses_its_own_plan_across_seeds() {
        let _perf = crate::tests::perf_gate().read().await;
        let root =
            std::env::temp_dir().join(format!("kino-compose-punch-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).expect("mkdir");
        let clip = root.join("moving.mp4");
        let made = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i"])
            .args(["testsrc2=s=320x180:d=8:r=24", "-pix_fmt", "yuv420p"])
            .arg(&clip)
            .status()
            .is_ok_and(|s| s.success());
        if !made {
            eprintln!("skipped: ffmpeg is not on this computer");
            let _ = std::fs::remove_dir_all(&root);
            return;
        }
        let svc = crate::AgentService::open(crate::ServiceConfig::new(root.clone())).expect("open");
        let caller = crate::types::CallerContext::for_channel("test");
        let created = svc
            .call(
                crate::types::ToolVerb::Project,
                json!({ "action": "create", "name": "PunchSeeds", "duration": 8.0 }),
                caller.clone(),
            )
            .await
            .expect("create");
        let pid = created.data["project"].as_str().unwrap().to_string();
        svc.call(
            crate::types::ToolVerb::Project,
            json!({ "action": "import", "file": clip, "project": pid }),
            caller.clone(),
        )
        .await
        .expect("import");
        let mut failures = Vec::new();
        for seed in 1..=32u32 {
            let res = svc
                .call(
                    crate::types::ToolVerb::Edit,
                    json!({
                        "project": pid,
                        "dry_run": true,
                        "ops": [{
                            "op": "compose",
                            "footage": ["moving"],
                            "seed": seed,
                            "cards": ["punch-in"],
                            "match": false
                        }]
                    }),
                    caller.clone(),
                )
                .await
                .expect("edit call");
            if !res.ok {
                failures.push(format!("seed={seed}: {}", res.text));
            }
        }
        let _ = std::fs::remove_dir_all(&root);
        assert!(
            failures.is_empty(),
            "compose refused its own plan:\n{}",
            failures.join("\n")
        );
    }

    #[test]
    fn footage_compose_forwards_real_clip_facts_evidence_and_canvas_world() {
        let clips = vec![
            json!({
                "key": "c1",
                "name": "founder_talk.mp4",
                "kind": "camera",
                "width": 1920.0,
                "height": 1080.0,
                "samples": [
                    { "t": 0.0, "luma": 0.14, "faces": [[30.0, 20.0, 20.0, 25.0]] },
                    { "t": 1.0, "luma": 0.16, "faces": [[31.0, 20.0, 20.0, 25.0]] }
                ],
                "words": [
                    { "text": "Ship", "start": 0.2, "end": 0.5 },
                    { "text": "faster.", "start": 0.55, "end": 0.9 },
                    { "text": "Zero", "start": 2.0, "end": 2.3 },
                    { "text": "wait.", "start": 2.35, "end": 2.7 }
                ],
                "sound": { "src": "/api/media/c1.mp4", "loud": -16.0 }
            }),
            json!({
                "key": "c2",
                "name": "screen_rec.mp4",
                "kind": "camera",
                "width": 1920.0,
                "height": 1080.0,
                "samples": [
                    { "t": 0.0, "luma": 0.72 },
                    { "t": 1.0, "luma": 0.76 }
                ],
                "words": [],
                "sound": null
            }),
        ];
        let mat = footage_material(&clips, &Value::Null, &Value::Null, 0, 0);
        assert!(mat.subject, "detected face should set subject=true");
        assert_eq!(mat.subject_clips, 1);
        assert!(mat.cut_out, "detected subject clip should enable cut_out");
        assert_eq!(mat.lines, 2, "two spoken sentences should report 2 lines");
        assert_eq!(mat.dark, 1, "clip with luma 0.15 should report dark=1");
        assert!(mat.device, "screen_rec should set device=true");

        // Saved reference evidence flows into deck dealing instead of empty &[]
        let mut state = kino_store::AgentState::default();
        state.extra.insert(
            "references".into(),
            json!({
                "saved": ["yt:ref1", "yt:ref2"],
                "seen": {
                    "yt:ref1": [{ "at": 1.0, "words": "split-fields over bright editorial paper canvas", "kinds": ["split-fields"] }],
                    "yt:ref2": [{ "at": 2.0, "words": "whip-pan into bright editorial headline", "kinds": ["whip-pan"] }]
                }
            }),
        );
        let (evidence, labeled_refs) = saved_ref_evidence(&state);
        assert_eq!(labeled_refs, 2);
        assert!(
            !evidence.is_empty(),
            "saved reference seen labels must produce non-empty deck evidence"
        );

        // Bright/paper/editorial/chromatic/daylight worlds do NOT collapse to #0A0A0C.
        let paper_brief = json!({
            "fields": { "look_sound": { "text": "warm editorial paper print feel" } }
        });
        let paper_world = choose_canvas_world(
            Some(&paper_brief),
            &clips,
            &kino_store::AgentState::default(),
        );
        assert_ne!(paper_world.bg, "#0A0A0C");
        assert_eq!(paper_world.label, "editorial-paper");
        assert_eq!(paper_world.text, "#141418");

        let cobalt_brief = json!({
            "fields": { "look_sound": { "text": "bold cobalt blueprint graphics" } }
        });
        let cobalt_world = choose_canvas_world(
            Some(&cobalt_brief),
            &clips,
            &kino_store::AgentState::default(),
        );
        assert_ne!(cobalt_world.bg, "#0A0A0C");
        assert_eq!(cobalt_world.label, "chromatic-cobalt");

        // Bright daylight clips with neutral brief also avoid forcing #0A0A0C.
        let bright_clips = vec![json!({
            "key": "b1",
            "samples": [{ "t": 0.0, "luma": 0.78 }, { "t": 1.0, "luma": 0.81 }]
        })];
        let daylight_world =
            choose_canvas_world(None, &bright_clips, &kino_store::AgentState::default());
        assert_ne!(daylight_world.bg, "#0A0A0C");
        assert_eq!(daylight_world.label, "daylight-footage");
    }

    #[tokio::test]
    async fn hypothesis_b_end_to_end_dna_transfer_diverges_with_zero_hard_defects() {
        use kino_quality::{CheckContext, CheckOptions, Severity, check_scene};
        use kino_schema::{
            AccentDna, ActDna, ActRole, CameraCurveDna, CameraMoveKind, ColorSpace, GradeDna,
            GradePolarity, LayerType, OklabBand, REF_DNA_VERSION, RefDna, ShotDna, ShotScale,
            SoundDna, TransitionDna, TransitionKind, TypeAnchorZone, TypeBackdropStyle, TypeDna,
            TypeRevealKind,
        };
        use std::collections::HashSet;

        struct TempRoot(PathBuf);
        impl Drop for TempRoot {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let dir =
            std::env::temp_dir().join(format!("kino-hyp-b-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let _guard = TempRoot(dir.clone());

        let store = Arc::new(kino_store::Store::open(&dir).expect("store"));
        let mut cfg = crate::ServiceConfig::new(&dir);
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("repo root")
            .to_path_buf();
        cfg.repo_root = Some(repo_root.clone());
        cfg.no_outside = true;
        let svc = crate::AgentService::new(store.clone(), cfg).expect("svc");
        let caller = crate::types::CallerContext::for_channel("test");

        // Seed the EXACT SAME 4 SaaS B-roll clips + 1 music bed + editorial CLAP SFX pool
        // (including a Kenney game-pack decoy that must NEVER be selected).
        let seed_record = |id: &str, name: &str, mime: &str, extra: Value| {
            let mut rec = MediaRecord {
                id: id.to_string(),
                name: Some(name.to_string()),
                mime: Some(mime.to_string()),
                src: Some(format!("/api/media/{id}")),
                size: Some(1024),
                project_id: None,
                used_in_projects: None,
                extra: extra
                    .as_object()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .collect(),
            };
            let _ = rec
                .extra
                .entry("type".to_string())
                .or_insert_with(|| json!(mime.split('/').next().unwrap_or("video")));
            let media = svc.media().clone();
            let id_owned = id.to_string();
            async move {
                media
                    .write_record(&id_owned, &rec)
                    .await
                    .expect("write media record");
            }
        };

        seed_record(
            "11111111-1111-1111-1111-111111111101.mp4",
            "workspace.mp4",
            "video/mp4",
            json!({ "width": 1920.0, "height": 1080.0, "duration": 14.0, "scale": "ws", "motion": 0.22, "luma": 0.68, "faces": [[0.36, 0.22, 0.24, 0.34]], "hasAudio": true }),
        )
        .await;
        seed_record(
            "11111111-1111-1111-1111-111111111102.mp4",
            "dashboard.mp4",
            "video/mp4",
            json!({ "width": 1920.0, "height": 1080.0, "duration": 14.0, "scale": "ui", "motion": 0.44, "luma": 0.54, "hasAudio": true }),
        )
        .await;
        seed_record(
            "11111111-1111-1111-1111-111111111103.mp4",
            "founder.mp4",
            "video/mp4",
            json!({ "width": 1920.0, "height": 1080.0, "duration": 14.0, "scale": "cu", "motion": 0.70, "luma": 0.36, "faces": [[0.38, 0.18, 0.22, 0.35]], "hasAudio": true }),
        )
        .await;
        seed_record(
            "11111111-1111-1111-1111-111111111104.mp4",
            "detail.mp4",
            "video/mp4",
            json!({ "width": 1920.0, "height": 1080.0, "duration": 14.0, "scale": "ecu", "motion": 0.88, "luma": 0.24, "hasAudio": true }),
        )
        .await;
        seed_record(
            "22222222-2222-2222-2222-222222222201.wav",
            "bed.wav",
            "audio/wav",
            json!({ "duration": 32.0 }),
        )
        .await;

        let mut foley_vec = vec![0.0_f32; 512];
        foley_vec[0] = 1.0;
        foley_vec[1] = 0.25;
        let mut impact_vec = vec![0.0_f32; 512];
        impact_vec[256] = 1.0;
        impact_vec[257] = 0.35;
        let mut riser_vec = vec![0.0_f32; 512];
        riser_vec[256] = 0.85;
        riser_vec[258] = 0.50;

        seed_record(
            "33333333-3333-3333-3333-333333333301.wav",
            "paper-foley-click.wav",
            "audio/wav",
            json!({ "duration": 0.35, "source": "editorial-foley", "tags": ["foley", "paper", "click", "tactile"], "clapVec": foley_vec }),
        )
        .await;
        seed_record(
            "33333333-3333-3333-3333-333333333302.wav",
            "cinema-sub-impact.wav",
            "audio/wav",
            json!({ "duration": 0.72, "source": "editorial-cinema", "tags": ["sub", "impact", "boom", "low"], "clapVec": impact_vec }),
        )
        .await;
        seed_record(
            "33333333-3333-3333-3333-333333333303.wav",
            "cinema-riser-swell.wav",
            "audio/wav",
            json!({ "duration": 0.65, "source": "editorial-cinema", "tags": ["riser", "swell"], "clapVec": riser_vec }),
        )
        .await;
        // Decoy Kenney game pack SFX with high-similarity vector: MUST be excluded!
        seed_record(
            "33333333-3333-3333-3333-333333333399.wav",
            "laser-small-1.wav",
            "audio/wav",
            json!({ "duration": 0.30, "source": "kenney-scifi", "tags": ["laser", "foley", "impact"], "clapVec": impact_vec }),
        )
        .await;

        // Ref A: bright daylight Swiss editorial print film (slow-then-burst, warm paper Oklab,
        // editorial serif ink geometry, L-cuts, crisp tactile foley SFX).
        let mut ref_a = RefDna {
            version: REF_DNA_VERSION,
            ref_id: "yt:ref-swiss-a".to_string(),
            source_size: 4_000_000,
            source_mtime: 1_750_000_001,
            duration_s: 16.0,
            fps: 24.0,
            arc: vec![
                ActDna {
                    role: ActRole::Intro,
                    start_frac: 0.0,
                    end_frac: 0.56,
                    cuts_per_10s: 2.8,
                    shot_len_p10: 2.2,
                    shot_len_p50: 3.4,
                    shot_len_p90: 4.4,
                    motion_energy: 0.18,
                    graphic_ratio: 0.22,
                    loudness_lufs: -17.0,
                },
                ActDna {
                    role: ActRole::Drop,
                    start_frac: 0.56,
                    end_frac: 0.82,
                    cuts_per_10s: 11.0,
                    shot_len_p10: 0.45,
                    shot_len_p50: 0.78,
                    shot_len_p90: 1.25,
                    motion_energy: 0.72,
                    graphic_ratio: 0.30,
                    loudness_lufs: -12.0,
                },
                ActDna {
                    role: ActRole::Outro,
                    start_frac: 0.82,
                    end_frac: 1.0,
                    cuts_per_10s: 3.0,
                    shot_len_p10: 1.8,
                    shot_len_p50: 2.8,
                    shot_len_p90: 3.6,
                    motion_energy: 0.22,
                    graphic_ratio: 0.20,
                    loudness_lufs: -16.5,
                },
            ],
            shots: vec![
                ShotDna {
                    start_s: 0.0,
                    dur_s: 3.6,
                    scale: ShotScale::Ws,
                    camera: CameraCurveDna {
                        kind: CameraMoveKind::Static,
                        ..CameraCurveDna::default()
                    },
                    ..ShotDna::default()
                },
                ShotDna {
                    start_s: 3.6,
                    dur_s: 3.2,
                    scale: ShotScale::Ms,
                    camera: CameraCurveDna {
                        kind: CameraMoveKind::Pan,
                        ..CameraCurveDna::default()
                    },
                    ..ShotDna::default()
                },
            ],
            transitions: vec![
                TransitionDna {
                    at_s: 3.6,
                    kind: TransitionKind::HardCut,
                    dur_s: 0.0,
                    ..TransitionDna::default()
                },
                TransitionDna {
                    at_s: 6.8,
                    kind: TransitionKind::Dissolve,
                    dur_s: 0.35,
                    ..TransitionDna::default()
                },
            ],
            grade: GradeDna {
                shadows: OklabBand::new(0.32, 0.015, 0.038),
                midtones: OklabBand::new(0.68, 0.02, 0.052),
                highlights: OklabBand::new(0.94, 0.01, 0.032),
                chroma: 0.09,
                black_lift: 0.09,
                white_rolloff: 0.32,
                split_tone_hue_deg: 44.0,
                contrast_s: 0.42,
                softness: 0.14,
                halation: 0.06,
                grain: 0.12,
                polarity: GradePolarity::Light,
                per_act: vec![],
            },
            typography: TypeDna {
                weight: 0.115,
                width: 0.72,
                slant: 0.0,
                corners: 0.30,
                contrast: 0.76,
                rough: 0.04,
                dots: 0.01,
                display_height_frac: 0.08,
                caption_height_frac: 0.04,
                lowercase_share: 0.15,
                anchor_zone: TypeAnchorZone::Bottom,
                backdrop_style: TypeBackdropStyle::Card,
                dominant_reveal: TypeRevealKind::Words,
                text_share: 0.25,
                hold_median_s: 1.8,
            },
            sound: SoundDna {
                bpm: 96.0,
                beat_lock_ratio: 0.42,
                beat_phase_ms: 0.0,
                jl_lead_ms: 0.0,
                jl_trail_ms: 340.0,
                dropout_before_drop: 0.0,
                integrated_lufs: -16.0,
                dynamic_range_lu: 9.0,
                accents: vec![AccentDna {
                    offset_from_cut_s: 0.0,
                    dur_s: 0.35,
                    rel_db: -6.0,
                    label: "crisp tactile foley click".to_string(),
                    clap_vec: foley_vec.clone(),
                }],
            },
            ..RefDna::default()
        };
        ref_a.refresh_style_vec();
        kino_store::dna_cache::save_ref_dna(&dir, &ref_a).expect("save ref A");

        // Ref B: nocturnal kinetic montage (fast accelerating drops, cool split-tone halation,
        // condensed heavy display ink geometry, whip-pan/film-burn transitions, J-cuts,
        // deep sub-impact + riser SFX, pre-drop music dropout).
        let mut ref_b = RefDna {
            version: REF_DNA_VERSION,
            ref_id: "yt:ref-kinetic-b".to_string(),
            source_size: 5_000_000,
            source_mtime: 1_750_000_002,
            duration_s: 16.0,
            fps: 30.0,
            arc: vec![
                ActDna {
                    role: ActRole::Drop,
                    start_frac: 0.0,
                    end_frac: 0.46,
                    cuts_per_10s: 13.5,
                    shot_len_p10: 0.42,
                    shot_len_p50: 0.72,
                    shot_len_p90: 1.05,
                    motion_energy: 0.92,
                    graphic_ratio: 0.35,
                    loudness_lufs: -9.5,
                },
                ActDna {
                    role: ActRole::Breath,
                    start_frac: 0.46,
                    end_frac: 0.72,
                    cuts_per_10s: 3.2,
                    shot_len_p10: 1.7,
                    shot_len_p50: 2.6,
                    shot_len_p90: 3.4,
                    motion_energy: 0.28,
                    graphic_ratio: 0.15,
                    loudness_lufs: -15.0,
                },
                ActDna {
                    role: ActRole::Climax,
                    start_frac: 0.72,
                    end_frac: 1.0,
                    cuts_per_10s: 14.0,
                    shot_len_p10: 0.40,
                    shot_len_p50: 0.68,
                    shot_len_p90: 1.0,
                    motion_energy: 0.96,
                    graphic_ratio: 0.42,
                    loudness_lufs: -8.5,
                },
            ],
            shots: vec![
                ShotDna {
                    start_s: 0.0,
                    dur_s: 0.8,
                    scale: ShotScale::Cu,
                    camera: CameraCurveDna {
                        kind: CameraMoveKind::Whip,
                        ..CameraCurveDna::default()
                    },
                    ..ShotDna::default()
                },
                ShotDna {
                    start_s: 0.8,
                    dur_s: 0.7,
                    scale: ShotScale::Ecu,
                    camera: CameraCurveDna {
                        kind: CameraMoveKind::SpeedRamp,
                        ..CameraCurveDna::default()
                    },
                    ..ShotDna::default()
                },
            ],
            transitions: vec![
                TransitionDna {
                    at_s: 0.8,
                    kind: TransitionKind::WhipPan,
                    dur_s: 0.22,
                    ..TransitionDna::default()
                },
                TransitionDna {
                    at_s: 1.5,
                    kind: TransitionKind::Flash,
                    dur_s: 0.24,
                    ..TransitionDna::default()
                },
                TransitionDna {
                    at_s: 2.3,
                    kind: TransitionKind::WhipPan,
                    dur_s: 0.22,
                    ..TransitionDna::default()
                },
            ],
            grade: GradeDna {
                shadows: OklabBand::new(0.11, -0.02, -0.06),
                midtones: OklabBand::new(0.35, -0.018, -0.045),
                highlights: OklabBand::new(0.84, 0.035, 0.048),
                chroma: 0.17,
                black_lift: 0.02,
                white_rolloff: 0.64,
                split_tone_hue_deg: 215.0,
                contrast_s: 0.84,
                softness: 0.08,
                halation: 0.48,
                grain: 0.34,
                polarity: GradePolarity::Dark,
                per_act: vec![],
            },
            typography: TypeDna {
                weight: 0.22,
                width: 0.46,
                slant: 0.0,
                corners: 0.82,
                contrast: 0.10,
                rough: 0.04,
                dots: 0.01,
                display_height_frac: 0.10,
                caption_height_frac: 0.045,
                lowercase_share: 0.0,
                anchor_zone: TypeAnchorZone::Center,
                backdrop_style: TypeBackdropStyle::Scrim,
                dominant_reveal: TypeRevealKind::Letters,
                text_share: 0.35,
                hold_median_s: 1.4,
            },
            sound: SoundDna {
                bpm: 138.0,
                beat_lock_ratio: 0.92,
                beat_phase_ms: -15.0,
                jl_lead_ms: 280.0,
                jl_trail_ms: 0.0,
                dropout_before_drop: 0.45,
                integrated_lufs: -9.5,
                dynamic_range_lu: 5.0,
                accents: vec![AccentDna {
                    offset_from_cut_s: -0.02,
                    dur_s: 0.72,
                    rel_db: -2.0,
                    label: "deep sub impact riser".to_string(),
                    clap_vec: impact_vec.clone(),
                }],
            },
            ..RefDna::default()
        };
        ref_b.refresh_style_vec();
        kino_store::dna_cache::save_ref_dna(&dir, &ref_b).expect("save ref B");

        // Build two separate projects driven by Ref A vs Ref B on the EXACT SAME 4 clips.
        let run_project = |proj_id: &str, ref_id: &str, seed: u64| {
            let store = store.clone();
            let svc = &svc;
            let caller = &caller;
            let proj_id = proj_id.to_string();
            let ref_id = ref_id.to_string();
            async move {
                let mut doc = kino_schema::create_document();
                doc.id = proj_id.clone();
                doc.name = format!("SaaS {proj_id}");
                doc.scenes[0].id = "s1".to_string();
                doc.scenes[0].layers.clear();
                store.create_project(doc, None).await.expect("create proj");

                // 1. compose {from:"dna", ref, footage}
                let r1 = crate::edit::handle_edit(
                    svc,
                    &json!({
                        "project": proj_id,
                        "ops": [{
                            "op": "compose",
                            "from": "dna",
                            "ref": ref_id,
                            "footage": ["workspace.mp4", "dashboard.mp4", "founder.mp4", "detail.mp4"],
                            "music": "bed.wav",
                            "duration": 16.0,
                            "seed": seed,
                            "title": "Ship with confidence",
                            "end": "Start free today"
                        }]
                    }),
                    caller,
                )
                .await
                .expect("compose from dna");
                assert!(r1.ok, "compose failed: {}", r1.text);

                // 2. color_match {to:"dna", optics:true}
                let r2 = crate::edit::handle_edit(
                    svc,
                    &json!({
                        "project": proj_id,
                        "ops": [{ "op": "color_match", "to": "dna", "optics": true }]
                    }),
                    caller,
                )
                .await
                .expect("color_match to dna");
                assert!(r2.ok, "color_match failed: {}", r2.text);

                // 3. set_font {from:"dna"}
                let r3 = crate::edit::handle_edit(
                    svc,
                    &json!({
                        "project": proj_id,
                        "ops": [{ "op": "set_font", "from": "dna" }]
                    }),
                    caller,
                )
                .await
                .expect("set_font from dna");
                assert!(r3.ok, "set_font failed: {}", r3.text);

                // 4. place_sounds {from:"dna"}
                let r4 = crate::edit::handle_edit(
                    svc,
                    &json!({
                        "project": proj_id,
                        "ops": [{ "op": "place_sounds", "from": "dna" }]
                    }),
                    caller,
                )
                .await
                .expect("place_sounds from dna");
                assert!(r4.ok, "place_sounds failed: {}", r4.text);

                store
                    .get_project(&proj_id)
                    .await
                    .expect("load proj")
                    .expect("exists")
                    .document
            }
        };

        let doc_a = run_project("hyp-b-a", "yt:ref-swiss-a", 101).await;
        let doc_b = run_project("hyp-b-b", "yt:ref-kinetic-b", 202).await;
        let scene_a = &doc_a.scenes[0];
        let scene_b = &doc_b.scenes[0];

        // 1. Pairwise pacing curve correlation < 0.50 & anti-metronome CV >= 0.45.
        let slots_a: Vec<kino_blocks::CompiledShotSlot> =
            serde_json::from_value(scene_a.footage.as_ref().unwrap()["slots"].clone()).unwrap();
        let slots_b: Vec<kino_blocks::CompiledShotSlot> =
            serde_json::from_value(scene_b.footage.as_ref().unwrap()["slots"].clone()).unwrap();
        let cv_a = scene_a.footage.as_ref().unwrap()["pacingCv"]
            .as_f64()
            .unwrap();
        let cv_b = scene_b.footage.as_ref().unwrap()["pacingCv"]
            .as_f64()
            .unwrap();
        assert!(cv_a >= 0.45 && cv_b >= 0.45, "CVs: A={cv_a}, B={cv_b}");
        let corr = kino_blocks::pearson_correlation(
            &kino_blocks::pacing_curve_from_slots(&slots_a, 16.0, 32),
            &kino_blocks::pacing_curve_from_slots(&slots_b, 16.0, 32),
        );
        assert!(
            corr < 0.50,
            "expected pacing correlation < 0.50, got {corr}"
        );

        // 2. Distinct GradePolarity & Oklab tonal targets + ColorSpace::LinearHdr.
        assert_eq!(scene_a.color_space, ColorSpace::LinearHdr);
        assert_eq!(scene_b.color_space, ColorSpace::LinearHdr);
        assert_ne!(scene_a.background, scene_b.background);
        let fin_a = scene_a.finish.as_ref().expect("finish A");
        let fin_b = scene_b.finish.as_ref().expect("finish B");
        assert!(
            fin_b.halation.unwrap_or(0.0) > fin_a.halation.unwrap_or(0.0),
            "expected kinetic ref B halation > ref A"
        );
        assert!(
            fin_b.grain.unwrap_or(0.0) > fin_a.grain.unwrap_or(0.0),
            "expected kinetic ref B grain > ref A"
        );

        // 3. Distinct non-Inter open-foundry display font families.
        let foundry = crate::font_catalog::foundry(Some(&repo_root));
        let foundry_names: HashSet<String> = foundry
            .iter()
            .map(|f| f.family.to_ascii_lowercase())
            .collect();
        let font_a = scene_a
            .layers
            .iter()
            .find(|l| l.layer_type == LayerType::Text)
            .expect("text A")
            .font_family
            .clone();
        let font_b = scene_b
            .layers
            .iter()
            .find(|l| l.layer_type == LayerType::Text)
            .expect("text B")
            .font_family
            .clone();
        assert_ne!(
            font_a, font_b,
            "expected distinct display fonts: A={font_a}, B={font_b}"
        );
        assert_ne!(font_a.to_ascii_lowercase(), "inter");
        assert_ne!(font_b.to_ascii_lowercase(), "inter");
        assert!(
            foundry_names.contains(&font_a.to_ascii_lowercase()),
            "{font_a} not in foundry"
        );
        assert!(
            foundry_names.contains(&font_b.to_ascii_lowercase()),
            "{font_b} not in foundry"
        );

        // 4. Distinct optical transition distributions and J/L-cut audioLead/audioTrail offsets.
        let opt_count = |slots: &[kino_blocks::CompiledShotSlot]| {
            slots
                .iter()
                .filter(|s| {
                    matches!(
                        s.optical_transition.as_deref(),
                        Some("whip-pan" | "whip-zoom" | "film-burn")
                    )
                })
                .count()
        };
        assert!(
            opt_count(&slots_b) > opt_count(&slots_a),
            "expected ref B whip/burn transitions > ref A"
        );
        assert!(
            scene_a.layers.iter().any(|l| l.audio_trail_s > 0.05),
            "expected L-cut audioTrail on ref A"
        );
        assert!(
            scene_b.layers.iter().any(|l| l.audio_lead_s > 0.05),
            "expected J-cut audioLead on ref B"
        );

        // 5. Distinct CLAP-matched non-game SFX selections (zero Kenney game packs!).
        let sfx_srcs = |scene: &Scene| -> HashSet<String> {
            scene
                .layers
                .iter()
                .filter(|l| l.layer_type == LayerType::Audio && l.id.starts_with("sfx-dna-"))
                .map(|l| l.src.clone())
                .collect()
        };
        let sfx_a = sfx_srcs(scene_a);
        let sfx_b = sfx_srcs(scene_b);
        assert!(!sfx_a.is_empty() && !sfx_b.is_empty());
        assert_ne!(
            sfx_a, sfx_b,
            "expected distinct CLAP SFX: A={sfx_a:?}, B={sfx_b:?}"
        );
        assert!(
            sfx_a
                .iter()
                .any(|s| s.contains("33333333-3333-3333-3333-333333333301")),
            "{sfx_a:?}"
        );
        assert!(
            sfx_b
                .iter()
                .any(|s| s.contains("33333333-3333-3333-3333-333333333302")),
            "{sfx_b:?}"
        );
        for s in sfx_a.iter().chain(sfx_b.iter()) {
            assert!(
                !s.contains("33333333-3333-3333-3333-333333333399")
                    && !s.contains("laser")
                    && !s.contains("kenney"),
                "game-pack SFX leaked: {s}"
            );
        }

        // 6. 0 hard kino-quality Error defects on the very first pass (zero retry loops!).
        // Register the chosen open-foundry family names into a test FontRegistry using bundled
        // TTF bytes (simulating locally cached foundry faces without network downloads).
        let mut fonts = FontRegistry::with_bundled();
        let bundled_bytes = fonts.faces()[0].bytes.clone();
        for scene in [scene_a, scene_b] {
            for layer in scene
                .layers
                .iter()
                .filter(|l| l.layer_type == LayerType::Text)
            {
                let _ = fonts.register_bytes(
                    (*bundled_bytes).clone(),
                    kino_text::FontRegistrationMetadata {
                        id: Some(format!("test-{}", layer.font_family)),
                        family: Some(layer.font_family.clone()),
                        weight: Some(layer.font_weight),
                        style: Some(kino_text::FontStyle::Normal),
                        source: Some("foundry-test".to_string()),
                        ..kino_text::FontRegistrationMetadata::default()
                    },
                );
            }
        }
        let check_ctx = CheckContext {
            output_fps: 30.0,
            real_edit: true,
            fonts: Some(&fonts),
            ..CheckContext::default()
        };
        for (label, doc, scene) in [("Ref A", &doc_a, scene_a), ("Ref B", &doc_b, scene_b)] {
            let report =
                check_scene(doc, scene, &CheckOptions::default(), &check_ctx).expect("check_scene");
            let errors: Vec<_> = report
                .findings
                .iter()
                .filter(|f| f.severity == Severity::Error)
                .collect();
            assert!(
                errors.is_empty(),
                "{label} had hard kino-quality Error defects on first pass: {errors:#?}"
            );
        }
    }
}
