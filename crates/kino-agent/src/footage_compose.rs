//! compose {footage}: a whole edit from the person's clips (`blocks.mjs applyFootage`,
//! `footage.mjs createFootageFacts`, `blocks-translate.mjs translateFootage`). The clips, music
//! and voice are measured here (each measure kept beside its file), the plan comes from
//! `kino_blocks::footage_plan`, and its ops run as one edit would run them, into a new scene or
//! the scene compose {footage} built before. match_references runs on it afterward unless
//! match:false.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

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

fn staying_of(message: &str) -> Option<f64> {
    let (_, after) = message.split_once(" needs ")?;
    let (number, _) = after.split_once(" s from ")?;
    number.trim().parse().ok()
}

/// What a compose {footage} leaves for its edit (`work.footage`, `work.plan`): the scene it built,
/// whether the finishing pass matches it to the references first, and the plan in words.
pub(crate) struct FootageWork {
    pub scene_id: String,
    pub matched: bool,
    pub plan: Vec<String>,
}

pub(crate) async fn apply(
    svc: &crate::AgentService,
    doc: &Document,
    op: &Value,
) -> Result<(Reached, FootageWork), String> {
    let empty = Map::new();
    let op = op.as_object().unwrap_or(&empty);
    let existing_id = op.get("sceneId").and_then(Value::as_str);
    let existing = existing_id.and_then(|id| doc.scenes.iter().find(|s| s.id == id));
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
    let voice_words: Vec<Value> = facts
        .voice
        .get("words")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let spoken = facts.clips.iter().any(|c| !clip_words(c).is_empty()) || !voice_words.is_empty();
    let all_words: String = facts
        .clips
        .iter()
        .flat_map(clip_words)
        .chain(voice_words.iter().cloned())
        .filter_map(|w| w.get("text").and_then(Value::as_str).map(str::to_string))
        .collect::<Vec<_>>()
        .join(" ");
    let name_of = |c: &Value| c["name"].as_str().unwrap_or("").to_lowercase();
    let material = crate::deck_variant::Material {
        known: true,
        video: facts.clips.iter().any(|c| c["kind"] != "picture"),
        pictures: true,
        picture_count: facts.clips.len(),
        text: spoken,
        numbers: all_words.chars().any(|c| c.is_ascii_digit()),
        sound: !facts.music.is_null()
            || !facts.voice.is_null()
            || facts.clips.iter().any(|c| !c["sound"].is_null()),
        device: facts.clips.iter().any(|c| {
            let name = name_of(c);
            name.contains("screen")
                || name.contains("recording")
                || name
                    .split(|ch: char| !ch.is_alphanumeric() && ch != '_')
                    .any(|w| w == "rec")
                || c["height"].as_f64().unwrap_or(0.0) >= 1.8 * c["width"].as_f64().unwrap_or(0.0)
        }),
        subject: false,
        subject_clips: 0,
        cut_out: false,
        lines: 0,
        dark: 0,
    };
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
            let doc_value = serde_json::to_value(doc).unwrap_or_default();
            let media = crate::deck_variant::media_keys(&doc_value);
            let message = brief
                .fields
                .get("message")
                .map_or(String::new(), |l| l.text.clone());
            let story = crate::deck_variant::story_of(&message);
            let asks: Vec<String> = brief.asks.iter().map(|ask| ask.text.clone()).collect();
            let asked = crate::deck_variant::asked_moves(&asks);
            let inputs = crate::deck_variant::DealInputs {
                style: style.as_ref(),
                material: &material,
                recent: crate::deck_variant::recent_tags(&recent, &media, &story),
                evidence: &[],
                asked: &asked,
            };
            let reroll = input.get("seed").and_then(Value::as_u64).unwrap_or(0) as u32;
            let mut deck = crate::deck_variant::deal_deck(&doc.id, reroll, &inputs);
            deck["lockedBy"] = json!("compose");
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
    let mut scene: Scene = serde_json::from_value(scene_value).map_err(|e| e.to_string())?;
    scene.width = f64::from(frame.width);
    scene.height = f64::from(frame.height);
    scene.duration = plan["duration"].as_f64().unwrap_or(scene.duration);
    scene.background = Paint::Solid("#0A0A0C".into());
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
            footage_brand(
                plan["treatment"].as_str().unwrap_or("calm"),
                seed,
                !from_refs,
            )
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
    let mut next = run_ops(svc, &working, &state, &scene_id, &ops_list)
        .await
        .map_err(|error| format!("compose {{footage}} could not build its plan: {error}"))?;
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
    // match:false keeps the footage's own exposure (compose matches it to the references by
    // default, in the finishing pass).
    let work = FootageWork {
        scene_id,
        matched: op.get("match") != Some(&Value::Bool(false)),
        plan: plan_words,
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

/// Most rounds of safe fixes the finishing pass runs (each round can make the next possible).
const FINISH_ROUNDS: usize = 3;

/// compose {footage}, before its edit is saved (`finishFootage`): match_references first (unless
/// match:false), then check fixes what it can in the new scene (up to three rounds, each fix
/// proven safe on a copy), the fixes' layers count as the edit's own (composing again replaces
/// them), and the receipt says what is left and the call to make next. The checks here are the
/// data checks; pixel checks stay with check {pixels:true}.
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
    let mut fonts = FontRegistry::with_bundled();
    crate::stage_media::StageMedia::new(svc.media()).register_fonts(&mut fonts, &document);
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
    let scenes = [scene_id.to_string()];
    let mut fixed: Vec<(String, Option<String>)> = Vec::new();
    let mut report = None;
    for _ in 0..FINISH_ROUNDS {
        let trial = crate::check::trial_fixes(&document, &scenes, None, &fonts, &facts, skip);
        report = trial.report;
        if trial.kept.is_empty() {
            break;
        }
        document = trial.document;
        fixed.extend(trial.kept);
        facts.remeasure_video(&document);
    }
    if !fixed.is_empty()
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
    let report = report.ok_or("compose {footage}: check could not read its scene")?;
    Ok((
        document,
        finished_report(&report.findings, matched, &fixed, codes, scene_id, shown),
    ))
}

/// The finishing pass's report (`finishFootage`'s `finished`): the counts, the fixes kept, the
/// findings left (errors first) and the call to make next.
fn finished_report(
    findings: &[kino_quality::Finding],
    matched: Option<String>,
    fixed: &[(String, Option<String>)],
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
    out.insert("fixed".into(), json!(fixed.len()));
    if !fixed.is_empty() {
        let lines: Vec<String> = fixed
            .iter()
            .take(6)
            .map(|(rule, id)| format!("{rule} {}", named(id.as_ref())))
            .collect();
        out.insert("fixedLines".into(), json!(lines));
    }
    if !left.is_empty() {
        out.insert("left".into(), json!(left));
    }
    out.insert(
        "next".into(),
        json!(if errors > 0 {
            "check (fix the errors it lists), then look {mode:\"review\"}"
        } else {
            "look {mode:\"review\"}"
        }),
    );
    Value::Object(out)
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}
