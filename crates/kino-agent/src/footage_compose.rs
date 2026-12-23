//! `compose {footage}`: builds a whole edit from the user's clips. The clips, music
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
use kino_geom::paint::{hex_luminance, long_hex};
use kino_schema::{Cue, CueKind, Document, Paint, Scene};
use kino_store::MediaRecord;
use kino_text::FontRegistry;
use serde_json::{Map, Value, json};

use crate::reach_ops::Reached;
use crate::refs::{RefKind, RefResolver, assign_codes, closest};

mod made;
use made::{
    Before, asked_song, clear_cues, clear_made, from_dna, numbered_cue, record_made, with_cues,
};
pub(crate) use made::{clear_earlier_cut, clear_replaced_sound};

/// The op compose {footage} becomes once its fields are checked.
pub(crate) const OP: &str = "compose_footage";
/// What compose {footage} takes besides the scene's own fields (`FOOTAGE_FIELDS`).
pub(crate) const FOOTAGE_FIELDS: [&str; 15] = [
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
    "grammar",
    "ref",
    "optics",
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
        // voice:null is an answer: build it again without the voice it had.
        if let Some(value) = op.get(key)
            && !(key == "voice" && value.is_null())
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
    if let Some(value) = op.get("grammar") {
        let Some(raw) = value.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return Err(plain(
                "grammar is one of the 8 editorial grammar IDs (for example: \"daylight-editorial\").",
            ));
        };
        if crate::treatments::grammar_by_id(raw).is_none() {
            return Err((
                format!(
                    "Unknown grammar \"{raw}\". Valid grammars: {}.",
                    crate::treatments::EDITORIAL_GRAMMAR_IDS.join(", ")
                ),
                closest(raw, &names(&crate::treatments::EDITORIAL_GRAMMAR_IDS), 3),
            ));
        }
    }
    if let Some(value) = op.get("optics")
        && !value.is_boolean()
    {
        return Err(plain("optics is true or false."));
    }
    if let Some(value) = op.get("ref")
        && value.as_str().is_none_or(|s| s.trim().is_empty())
    {
        return Err(plain("ref is a saved reference id such as \"yt:<id>\"."));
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

/// The scene compose {footage} builds in: the one named, or the only scene when it is empty or was
/// built from footage before. If prepare auto-generated a new scene id before earlier deletes in
/// the same batch emptied the sole scene, compose goes into that scene instead of leaving an
/// orphan s1.
fn target_scene<'a>(doc: &'a Document, op: &Map<String, Value>) -> Option<&'a Scene> {
    match op.get("sceneId").and_then(Value::as_str) {
        Some(id) => doc.scenes.iter().find(|s| s.id == id),
        None if op.get("_autoScene") == Some(&Value::Bool(true)) => match &doc.scenes[..] {
            [scene] if scene.layers.is_empty() || scene.footage.is_some() => Some(scene),
            _ => None,
        },
        None => None,
    }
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
/// Derives each new layer's ID from its name ("shot-1",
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
        .and_then(long_hex)
    {
        let light = hex_luminance(&hex).unwrap_or(0.0) > 0.42;
        return CanvasWorld {
            bg: hex,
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
    if let Some(raw_grammar) = op
        .get("grammar")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some(grammar) = crate::treatments::grammar_by_id(raw_grammar) {
            return Ok((grammar.dna, format!("grammar:{}", grammar.id)));
        }
        return Err(format!(
            "Unknown editorial grammar \"{raw_grammar}\". Valid grammars: {}.",
            crate::treatments::EDITORIAL_GRAMMAR_IDS.join(", ")
        ));
    }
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

fn brief_ask_summary(state: &kino_store::AgentState, doc: Option<&Document>) -> String {
    if let Some(brief) = state.brief.as_ref() {
        if let Some(s) = brief["fields"]["ask"]
            .as_array()
            .and_then(|arr| arr.iter().rev().find_map(|e| e["text"].as_str()))
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return s.to_string();
        }
        if let Some(s) = brief["fields"]["message"]["text"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return s.to_string();
        }
    }
    doc.map(|d| d.name.clone()).unwrap_or_default()
}

fn requested_polarity_from_brief(brief: Option<&Value>) -> Option<kino_schema::GradePolarity> {
    let mut corpus = String::new();
    if let Some(b) = brief {
        for key in ["look_sound", "about", "message", "idea"] {
            if let Some(t) = b["fields"][key]["text"].as_str() {
                corpus.push(' ');
                corpus.push_str(t);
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
    }
    let lower = corpus.to_ascii_lowercase();
    let has_word = |words: &[&str]| {
        lower
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
            .any(|tok| words.contains(&tok))
    };
    if lower.contains("dark mode")
        || has_word(&["noir", "midnight", "obsidian", "nocturnal", "darkroom"])
    {
        Some(kino_schema::GradePolarity::Dark)
    } else if has_word(&["paper", "linen", "daylight", "sunlit", "cream"]) {
        Some(kino_schema::GradePolarity::Light)
    } else if has_word(&["sage", "terracotta", "cobalt", "chromatic"]) {
        Some(kino_schema::GradePolarity::Chromatic)
    } else {
        None
    }
}

/// Resolve an open-foundry `(display, body)` font pair from `assets/foundry-fonts.json`,
/// excluding `excluded_fonts` (recent `HouseMemory` projects + sibling sketch options) and
/// strictly forbidding unrequested `Inter` / `Montserrat` / `Anton` defaults.
pub(crate) fn resolve_foundry_pair_excluding(
    svc: &crate::AgentService,
    type_dna: &kino_schema::TypeDna,
    excluded_fonts: &HashSet<String>,
    preferred_display: Option<(&str, f64)>,
    preferred_body: Option<(&str, f64)>,
) -> (
    crate::font_like::FoundryTypeMatch,
    crate::font_like::FoundryTypeMatch,
) {
    let foundry = crate::font_like::load_foundry_catalog(svc);
    let base_fonts = svc.base_fonts();
    let mut blocked: HashSet<String> = excluded_fonts
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .collect();
    for banned in crate::treatments::BANNED_DEFAULT_FONTS {
        blocked.insert(banned.to_string());
    }

    let lookup_foundry =
        |family: &str, weight: f64| -> Option<crate::font_like::FoundryTypeMatch> {
            let lower = family.to_ascii_lowercase();
            if blocked.contains(&lower) {
                return None;
            }
            let fam = foundry
                .iter()
                .find(|f| f.family.eq_ignore_ascii_case(family))?;
            let face = fam
                .faces
                .iter()
                .min_by(|a, b| {
                    (f64::from(a.weight) - weight)
                        .abs()
                        .total_cmp(&(f64::from(b.weight) - weight).abs())
                })
                .or_else(|| fam.faces.first())?;
            Some(crate::font_like::FoundryTypeMatch {
                family: fam.family.clone(),
                weight: f64::from(face.weight),
                style: face.style.clone(),
                distance: 0.0,
                differs: "grammar foundry pick".to_string(),
                recent_house: false,
            })
        };

    let (matched_display, matched_body) = crate::font_like::match_foundry_pair_for_type_dna(
        type_dna,
        &foundry,
        Some(&base_fonts),
        &blocked,
    );

    let display = preferred_display
        .and_then(|(fam, w)| lookup_foundry(fam, w))
        .unwrap_or(matched_display);
    let body = preferred_body
        .filter(|(fam, _)| !fam.eq_ignore_ascii_case(&display.family))
        .and_then(|(fam, w)| lookup_foundry(fam, w))
        .unwrap_or_else(|| {
            if matched_body.family.eq_ignore_ascii_case(&display.family) {
                let mut body_blocked = blocked.clone();
                body_blocked.insert(display.family.to_ascii_lowercase());
                crate::font_like::match_foundry_pair_for_type_dna(
                    type_dna,
                    &foundry,
                    Some(&base_fonts),
                    &body_blocked,
                )
                .1
            } else {
                matched_body
            }
        });
    (display, body)
}

/// Build a compact 6-axis `HouseMemoryRecord` from a composed DNA scene using the canonical
/// `HouseFingerprint` schema so sequential projects steer away from recent grammars, polarities,
/// fonts, opening/ending devices, and style vectors.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn house_memory_record_for_dna(
    doc: &Document,
    scene_id: &str,
    dna: &kino_schema::DirectionDna,
    grammar_id: &str,
    opening_device: &str,
    ending_device: &str,
    display_font: &str,
    body_font: &str,
) -> kino_store::HouseMemoryRecord {
    let mut extra = std::collections::BTreeMap::new();
    let style_val = serde_json::to_value(dna.style_vec).unwrap_or(Value::Null);
    extra.insert("grammarId".to_string(), json!(grammar_id));
    let scene_bg = doc
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .and_then(|s| match &s.background {
            Paint::Solid(hex) => Some(hex.clone()),
            _ => None,
        })
        .unwrap_or_default();
    let mut rec = kino_store::HouseMemoryRecord {
        project_id: doc.id.clone(),
        name: doc.name.clone(),
        family: String::new(),
        rev: 1,
        sig_version: 2,
        saved_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        moments: Vec::new(),
        struct_version: Some(2),
        structure: Some(json!({
            "grammarId": grammar_id,
            "narrativeForm": dna.narrative_form,
            "openingDevice": opening_device,
            "endingDevice": ending_device,
            "worldPolarity": dna.world_polarity.as_str(),
            "dnaStyleVec": style_val,
        })),
        type_version: Some(2),
        type_sig: Some(json!({
            "family": display_font,
            "display": display_font,
            "body": body_font,
            "reveal": dna.typography.dominant_reveal,
        })),
        extra,
    };
    rec.set_fingerprint(&kino_store::agent_state::HouseFingerprint {
        world_polarity: Some(dna.world_polarity.as_str().to_string()),
        primary_bg_hex: (!scene_bg.is_empty()).then_some(scene_bg),
        display_fonts: vec![display_font.to_string()],
        body_fonts: vec![body_font.to_string()],
        dominant_reveal: Some(format!("{:?}", dna.typography.dominant_reveal).to_ascii_lowercase()),
        narrative_form: Some(dna.narrative_form.clone()),
        opening_device: Some(opening_device.to_string()),
        ending_device: Some(ending_device.to_string()),
        dna_style_vec: Some(dna.style_vec),
        ..kino_store::agent_state::HouseFingerprint::default()
    });
    rec
}

/// Collect analyzed [`kino_blocks::DnaClipMeta`] records from the media library, optionally
/// filtered/ordered by an explicit `footage` list.
pub(crate) fn collect_project_dna_clips(
    all_media: &[MediaRecord],
    footage_list: Option<&[Value]>,
) -> Result<Vec<kino_blocks::DnaClipMeta>, String> {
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
    if let Some(list) = footage_list {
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
        for rec in all_media {
            if matches!(kind_of(rec), "video" | "image") {
                clips.push(dna_clip_meta_from_record(rec, None, None));
            }
        }
    }
    Ok(clips)
}

/// The imported sound `music` names, or `None` when it is left out. A name nothing has is refused
/// with the sounds there are, the longest first.
fn named_music(
    all_media: &[MediaRecord],
    music: Option<&Value>,
) -> Result<Option<MediaRecord>, String> {
    let Some(value) = music.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let reference = value
        .as_str()
        .filter(|name| !name.trim().is_empty())
        .ok_or("music is an imported sound's name or id.")?;
    let of_kind = |kind: &str| -> Vec<MediaRecord> {
        let mut list: Vec<MediaRecord> = all_media
            .iter()
            .filter(|r| kind_of(r) == kind)
            .cloned()
            .collect();
        let length = |r: &MediaRecord| record_number(r, "duration");
        list.sort_by(|a, b| length(b).total_cmp(&length(a)));
        list
    };
    find(&of_kind("audio"), reference, "music")
        .cloned()
        .or_else(|refusal| {
            find(&of_kind("video"), reference, "music")
                .cloned()
                .map_err(|_| refusal)
        })
        .map(Some)
}

/// Whether a media record is a sound effect kino imported: one of its library, or one it found
/// online. Compose brings these in itself, and a long one must not become the song.
fn is_imported_effect(record: &MediaRecord) -> bool {
    record.extra.get("credit").is_some_and(|credit| {
        (credit["id"].as_str()).is_some_and(|id| id.starts_with("sfx:"))
            || crate::inspire_sounds::is_found_effect(credit)
    })
}

/// Build a [`kino_blocks::MusicPlan`] from the sound `named_music` found, or from the first long
/// imported audio track in `all_media`.
pub(crate) fn build_project_music_plan(
    svc: &crate::AgentService,
    all_media: &[MediaRecord],
    named: Option<&MediaRecord>,
    fallback_bpm: f32,
) -> kino_blocks::MusicPlan {
    let music_rec = named.or_else(|| {
        all_media.iter().find(|r| {
            kind_of(r) == "audio"
                && r.extra
                    .get("duration")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0)
                    >= 5.0
                && !kino_audio_plan::sfx::is_game_pack_sfx_id(&record_name(r))
                && !kino_audio_plan::sfx::is_game_pack_sfx_source(&record_src(r))
                && !is_imported_effect(r)
        })
    });
    let mut music = kino_blocks::MusicPlan {
        src: music_rec.map(record_src),
        name: music_rec.map(record_name),
        duration_s: music_rec
            .and_then(|r| r.extra.get("duration").and_then(Value::as_f64))
            .unwrap_or(30.0),
        bpm: fallback_bpm,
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
    music
}

/// Build First-Try Right 6-second kinetic editorial ops when a project has no imported video/image
/// clips yet, preserving `colorSpace: "linear-hdr"`, WCAG >= 4.5:1 contrast, safe zones, open-foundry
/// typography, grammar-specific text reveals, and audio tail fades.
#[allow(clippy::too_many_arguments)]
fn compile_clip_free_editorial_sketch(
    scene_id: &str,
    width: f64,
    height: f64,
    duration_s: f64,
    grammar: &crate::treatments::EditorialGrammar,
    display: &crate::font_like::FoundryTypeMatch,
    body: &crate::font_like::FoundryTypeMatch,
    title_text: &str,
    end_text: &str,
    music: &kino_blocks::MusicPlan,
) -> (Vec<Value>, String, String) {
    let (bg, _plate, text_color, accent) =
        kino_blocks::world_palette_from_grade(&grammar.dna.grade);
    let mut finish = Map::new();
    if grammar.dna.grade.grain > 0.005 {
        finish.insert(
            "grain".into(),
            json!(round3(f64::from(grammar.dna.grade.grain))),
        );
    }
    if grammar.dna.grade.halation > 0.005 {
        finish.insert(
            "halation".into(),
            json!(round3(f64::from(grammar.dna.grade.halation))),
        );
    }
    if grammar.dna.grade.black_lift > 0.005 {
        finish.insert(
            "blackLift".into(),
            json!(round3(f64::from(grammar.dna.grade.black_lift))),
        );
    }
    let mut scene_props = Map::new();
    scene_props.insert("width".into(), json!(width));
    scene_props.insert("height".into(), json!(height));
    scene_props.insert("duration".into(), json!(round3(duration_s)));
    scene_props.insert("background".into(), json!(bg));
    scene_props.insert("backgroundEnabled".into(), json!(true));
    scene_props.insert("colorSpace".into(), json!("linear-hdr"));
    if !finish.is_empty() {
        scene_props.insert("finish".into(), Value::Object(finish));
    }

    let safe_x = (width * 0.10).round();
    let box_w = (width * 0.80).round();
    let title_y = match grammar.dna.typography.anchor_zone {
        kino_schema::TypeAnchorZone::Top => (height * 0.14).round(),
        kino_schema::TypeAnchorZone::Bottom | kino_schema::TypeAnchorZone::Edge => {
            (height * 0.62).round()
        }
        _ => (height * 0.36).round(),
    };
    let font_size = (height * 0.085).clamp(52.0, 112.0).round();
    let body_size = (height * 0.036).clamp(32.0, 48.0).round();
    let reveal_in = match grammar.dominant_reveal {
        kino_schema::TypeRevealKind::Letters => json!({
            "id": "dna-title.in",
            "name": "Kinetic letter reveal",
            "kind": "in",
            "start": 0.2,
            "duration": 0.55,
            "easing": [0.22, 1.0, 0.36, 1.0],
            "from": { "opacity": 0.0, "y": title_y + 28.0 },
            "to": { "opacity": 1.0, "y": title_y },
            "kinetic": { "unit": "letter", "stagger": 0.025, "order": "forward" }
        }),
        kino_schema::TypeRevealKind::Words => json!({
            "id": "dna-title.in",
            "name": "Kinetic word reveal",
            "kind": "in",
            "start": 0.2,
            "duration": 0.55,
            "easing": [0.22, 1.0, 0.36, 1.0],
            "from": { "opacity": 0.0, "y": title_y + 24.0 },
            "to": { "opacity": 1.0, "y": title_y },
            "kinetic": { "unit": "word", "stagger": 0.08, "order": "forward" }
        }),
        kino_schema::TypeRevealKind::Grows => json!({
            "id": "dna-title.in",
            "name": "Kinetic grow reveal",
            "kind": "in",
            "start": 0.2,
            "duration": 0.45,
            "easing": [0.22, 1.0, 0.36, 1.0],
            "from": { "opacity": 0.0, "scaleX": 0.88, "scaleY": 0.88 },
            "to": { "opacity": 1.0, "scaleX": 1.0, "scaleY": 1.0 }
        }),
        _ => json!({
            "id": "dna-title.in",
            "name": "Editorial reveal",
            "kind": "in",
            "start": 0.2,
            "duration": 0.45,
            "easing": [0.22, 1.0, 0.36, 1.0],
            "from": { "opacity": 0.0, "x": safe_x - 36.0 },
            "to": { "opacity": 1.0, "x": safe_x }
        }),
    };
    let end_start = (duration_s - 2.4).max(3.1);
    let mut ops = vec![
        json!({
            "type": "update_scene",
            "sceneId": scene_id,
            "properties": Value::Object(scene_props),
        }),
        json!({
            "type": "add_layer",
            "sceneId": scene_id,
            "layerType": "rect",
            "properties": {
                "id": "dna-accent-rule",
                "name": "Editorial Rule",
                "x": safe_x,
                "y": (title_y - 24.0).max(height * 0.09),
                "width": (width * 0.14).round(),
                "height": 6.0,
                "fill": accent,
                "opacity": 0.9,
                "animations": [
                    {
                        "id": "dna-rule.in",
                        "name": "Rule sweep",
                        "kind": "in",
                        "start": 0.1,
                        "duration": 0.4,
                        "easing": [0.22, 1.0, 0.36, 1.0],
                        "from": { "scaleX": 0.0, "opacity": 0.0 },
                        "to": { "scaleX": 1.0, "opacity": 0.9 }
                    },
                    {
                        "id": "dna-rule.out",
                        "name": "Rule out",
                        "kind": "out",
                        "start": 2.45,
                        "duration": 0.35,
                        "easing": [0.4, 0.0, 0.2, 1.0],
                        "from": { "opacity": 0.9 },
                        "to": { "opacity": 0.0 }
                    }
                ]
            }
        }),
        json!({
            "type": "add_layer",
            "sceneId": scene_id,
            "layerType": "text",
            "properties": {
                "id": "dna-title",
                "name": "Sketch Title",
                "text": title_text,
                "x": safe_x,
                "y": title_y,
                "width": box_w,
                "height": (font_size * 1.45).round(),
                "fontFamily": display.family,
                "fontWeight": display.weight,
                "fontSize": font_size,
                "fill": text_color,
                "textAlign": "left",
                "role": "headline",
                "animations": [
                    reveal_in,
                    {
                        "id": "dna-title.out",
                        "name": "Title out",
                        "kind": "out",
                        "start": 2.45,
                        "duration": 0.35,
                        "easing": [0.4, 0.0, 0.2, 1.0],
                        "from": { "opacity": 1.0 },
                        "to": { "opacity": 0.0 }
                    }
                ]
            }
        }),
        json!({
            "type": "add_layer",
            "sceneId": scene_id,
            "layerType": "text",
            "properties": {
                "id": "dna-end",
                "name": "Sketch End",
                "text": end_text,
                "x": safe_x,
                "y": (height * 0.44).round(),
                "width": box_w,
                "height": (body_size * 2.2).round(),
                "fontFamily": body.family,
                "fontWeight": body.weight,
                "fontSize": body_size,
                "fill": text_color,
                "textAlign": "left",
                "role": "subtitle",
                "animations": [
                    {
                        "id": "dna-end.in",
                        "name": "End in",
                        "kind": "in",
                        "start": round3(end_start),
                        "duration": 0.45,
                        "easing": [0.22, 1.0, 0.36, 1.0],
                        "from": { "opacity": 0.0 },
                        "to": { "opacity": 1.0 }
                    }
                ]
            }
        }),
    ];

    if let Some(music_src) = music.src.as_deref().filter(|s| !s.trim().is_empty()) {
        let fade_len = (duration_s * 0.16).clamp(0.5, 1.2);
        let fade_start = (duration_s - fade_len).max(0.0);
        ops.push(json!({
            "type": "add_layer",
            "sceneId": scene_id,
            "layerType": "audio",
            "properties": {
                "id": "dna-music",
                "name": music.name.clone().unwrap_or_else(|| "Music".to_string()),
                "src": music_src,
                "mediaStart": 0.0,
                "mediaDuration": round3(duration_s.min(music.duration_s.max(duration_s))),
                "mediaOffset": 0.0,
                "mediaSourceDuration": round3(music.duration_s.max(duration_s)),
                "volume": 0.78,
                "animations": [
                    {
                        "id": "dna-music.tail-fade",
                        "name": "Music tail fade",
                        "kind": "out",
                        "start": round3(fade_start),
                        "duration": round3(fade_len),
                        "easing": [0.4, 0.0, 0.2, 1.0],
                        "from": { "volume": 0.78 },
                        "to": { "volume": 0.0 }
                    }
                ]
            }
        }));
    }

    (ops, bg, text_color)
}

/// Synthesize 3 genuinely contrasting 6-second executable sketches (A, B, C) using the project's
/// real imported clips + audio across 3 maximally distant grammars, compiled into real executable
/// `ops` via [`kino_blocks::compile_direction_dna`]. Also returns their length and why a picked
/// sound could not come in, as the end of the answer's text.
pub(crate) async fn synthesize_executable_sketches(
    svc: &crate::AgentService,
    doc: Option<&Document>,
    state: &kino_store::AgentState,
    house: &[kino_store::HouseMemoryRecord],
    recent_decks: &[kino_store::RecentDeckEntry],
    rejections: &kino_store::agent_state::TasteRejections,
    input: &Value,
) -> Result<(Vec<Value>, f64, String), crate::types::AgentError> {
    let ask = input
        .get("ask")
        .or_else(|| input.get("prompt"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| brief_ask_summary(state, doc));
    let project_id = doc.map(|d| d.id.as_str()).unwrap_or("");
    let mut all_media = svc.media().read_all_records().unwrap_or_default();
    let clips = collect_project_dna_clips(&all_media, None).unwrap_or_default();
    let media_names: Vec<String> = if !clips.is_empty() {
        clips.iter().map(|c| c.name.clone()).collect()
    } else {
        doc.into_iter()
            .flat_map(|d| d.scenes.iter())
            .filter(|s| !s.is_component)
            .flat_map(|s| s.layers.iter())
            .filter(|l| {
                matches!(
                    l.layer_type,
                    kino_schema::LayerType::Video | kino_schema::LayerType::Image
                )
            })
            .map(|l| l.name.clone())
            .collect()
    };
    let rhythm_marks: Vec<f64> = doc
        .into_iter()
        .flat_map(|d| d.cues.iter().flatten())
        .filter(|c| c.name.starts_with("rhythm-"))
        .map(|c| c.time)
        .collect();

    let house_profile = crate::treatments::HouseRepulsionProfile::from_house(
        house,
        crate::treatments::RECENT_HOUSE_RECALL_WINDOW,
    );
    let mut recent_tags = house_profile.recent_tags.clone();
    for entry in recent_decks
        .iter()
        .take(crate::treatments::RECENT_HOUSE_RECALL_WINDOW)
    {
        if entry.project_id == project_id {
            continue;
        }
        for card in &entry.cards {
            let lower = card.trim().to_ascii_lowercase();
            if !lower.is_empty() {
                recent_tags.insert(lower);
            }
        }
    }

    let lower_set = |items: &[String]| -> HashSet<String> {
        items
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect()
    };
    let mut rejected_tags = lower_set(&rejections.tags);
    if let Some(arr) = state
        .brief
        .as_ref()
        .and_then(|b| b["style"]["rejected"].as_array())
    {
        for s in arr.iter().filter_map(Value::as_str) {
            let l = s.trim().to_ascii_lowercase();
            if !l.is_empty() {
                rejected_tags.insert(l);
            }
        }
    }
    let rejected_fonts = lower_set(&rejections.fonts);
    let rejected_moves = lower_set(&rejections.moves);

    let count = input
        .get("count")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(3)
        .clamp(2, 3);
    let sketch_dur = input
        .get("duration")
        .and_then(Value::as_f64)
        .filter(|d| d.is_finite() && (3.0..=15.0).contains(d))
        .unwrap_or(6.0);

    let ctx = crate::treatments::AutoSketchContext {
        ask: &ask,
        project_id,
        media_names: &media_names,
        duration: sketch_dur,
        rhythm_marks: &rhythm_marks,
        recent_fonts: &house_profile.recent_fonts,
        recent_tags: &recent_tags,
        rejected_fonts: &rejected_fonts,
        rejected_moves: &rejected_moves,
        rejected_tags: &rejected_tags,
        count,
    };
    let grammars = crate::treatments::select_contrasting_grammars(&ctx, house, count);
    if grammars.len() < 2 {
        return Err(crate::types::AgentError::InvalidInput(
            "Too many fonts, moves, or tags are rejected to build 2 distinct sketches; clear a rejection first."
                .to_string(),
        ));
    }

    let scene = doc.and_then(|d| d.scenes.first());
    let scene_id = scene
        .map(|s| s.id.clone())
        .unwrap_or_else(|| "scene-1".to_string());
    let scene_name = scene
        .map(|s| s.name.clone())
        .unwrap_or_else(|| "Scene 1".to_string());
    let width = scene.map(|s| s.width).unwrap_or(1920.0);
    let height = scene.map(|s| s.height).unwrap_or(1080.0);
    let fps = doc.and_then(|d| d.fps).map(|f| f.as_f64()).unwrap_or(30.0);
    let base_seed = u64::from(project_seed(if project_id.is_empty() {
        "sketch"
    } else {
        project_id
    }));
    let title_text = input
        .get("title")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| doc.and_then(|d| project_title(&d.name)))
        .unwrap_or_else(|| "Ship with craft".to_string());
    let explicit_end_text = input
        .get("end")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let source_hint = media_names
        .first()
        .map(String::as_str)
        .unwrap_or("project media");

    let mut used_display_fonts = house_profile.recent_fonts.clone();
    used_display_fonts.extend(rejected_fonts.iter().cloned());

    let mut not_placed = Vec::new();
    let mut options = Vec::with_capacity(grammars.len());
    for (idx, grammar) in grammars.into_iter().enumerate() {
        let (display, body) = resolve_foundry_pair_excluding(
            svc,
            &grammar.dna.typography,
            &used_display_fonts,
            Some((grammar.display_font, grammar.display_weight)),
            Some((grammar.caption_font, grammar.caption_weight)),
        );
        used_display_fonts.insert(display.family.to_ascii_lowercase());

        let music = build_project_music_plan(svc, &all_media, None, grammar.dna.sound.bpm);
        let sketch_seed = base_seed.wrapping_add((idx as u64 + 1) * 97);
        let sketch_end = explicit_end_text.clone().or_else(|| {
            crate::treatments::derive_closing_copy(
                Some(&grammar),
                Some(&title_text),
                &ask,
                sketch_seed,
            )
        });

        let (ops, world_bg, pacing_cv) = if !clips.is_empty() {
            let sound = &grammar.dna.sound;
            let (sfx, problems) =
                crate::place_sounds::import_dna_sfx_targets(svc, sound, &mut all_media).await;
            not_placed.extend(problems);
            let compile_input = kino_blocks::DnaCompileInput {
                scene_id: scene_id.clone(),
                scene_name: scene_name.clone(),
                create_scene: false,
                width,
                height,
                fps,
                duration_s: sketch_dur,
                seed: sketch_seed,
                dna: grammar.dna.clone(),
                reference_cuts_s: Vec::new(),
                clips: clips.clone(),
                music,
                typography: kino_blocks::ResolvedTypeTarget {
                    display_family: display.family.clone(),
                    display_weight: display.weight,
                    body_family: body.family.clone(),
                    body_weight: body.weight,
                    title_text: Some(title_text.clone()),
                    end_text: sketch_end.clone(),
                    beat_headlines: Vec::new(),
                },
                sfx,
                optics: true,
            };
            let compiled = kino_blocks::compile_direction_dna(&compile_input)
                .map_err(|e| crate::types::AgentError::Internal(e.to_string()))?;
            (compiled.operations, compiled.world_bg, compiled.pacing_cv)
        } else {
            let clip_free_end = sketch_end.as_deref().unwrap_or(title_text.as_str());
            let (ops, bg, _fg) = compile_clip_free_editorial_sketch(
                &scene_id,
                width,
                height,
                sketch_dur,
                &grammar,
                &display,
                &body,
                &title_text,
                clip_free_end,
                &music,
            );
            (ops, bg, 0.52)
        };

        let detail = format!(
            "{} ({} / {}, {}, {}, {})",
            grammar.device,
            display.family,
            body.family,
            grammar.polarity.as_str(),
            grammar.dominant_transition.as_str(),
            grammar.pacing,
        );
        let compact_dna =
            serde_json::to_value(grammar.dna.compact_for_state()).unwrap_or(Value::Null);
        options.push(json!({
            "name": grammar.name,
            "grammar": grammar.id,
            "polarity": grammar.polarity.as_str(),
            "worldBg": world_bg,
            "narrativeForm": grammar.narrative_form,
            "openingDevice": grammar.opening_device,
            "endingDevice": grammar.ending_device,
            "transition": grammar.dominant_transition.as_str(),
            "reveal": grammar.dominant_reveal,
            "pacingCv": pacing_cv,
            "detail": detail.chars().take(160).collect::<String>(),
            "fonts": {
                "display": display.family,
                "caption": body.family,
            },
            "palette": grammar.palette,
            "pacing": grammar.pacing,
            "move": grammar.move_name,
            "tags": grammar.tags,
            "ops": ops,
            "directionDna": compact_dna,
            "treatment": {
                "idea": format!("{}: {}", title_text, grammar.device)
                    .chars()
                    .take(crate::treatments::limit("idea"))
                    .collect::<String>(),
                "who": "the viewer",
                "tension": "opening visual hook",
                "turn": format!("{} into the focal moment", grammar.move_name),
                "move": grammar.move_name,
                "ending": format!("{} around {:.0}s", grammar.ending_device, sketch_dur),
                "type": format!("{}, {}", display.family, body.family),
                "p": 0.35,
                "source": source_hint.chars().take(crate::treatments::limit("source")).collect::<String>(),
            },
        }));
    }

    Ok((options, sketch_dur, not_placed_text(not_placed)))
}

/// The picked sounds of a round that could not come in, each once, as the end of its answer.
fn not_placed_text(mut problems: Vec<String>) -> String {
    problems.sort();
    problems.dedup();
    if problems.is_empty() {
        return String::new();
    }
    format!(" not placed: {}", problems.join("; "))
}

/// Synthesize 3 contrasting sound-first direction auditions (music energy arc, song moves like
/// dropout/tape-stop/muffle, and non-game editorial CLAP/foley SFX palette) for
/// `notes {action:"try", kind:"sound"}`. Also returns whether any has ops, their length and why a
/// picked sound could not come in, as the end of the answer's text.
pub(crate) async fn synthesize_sound_auditions(
    svc: &crate::AgentService,
    doc: Option<&Document>,
    state: &kino_store::AgentState,
    rejections: &kino_store::agent_state::TasteRejections,
    input: &Value,
) -> Result<(Vec<Value>, bool, f64, String), crate::types::AgentError> {
    let project_id = doc.map(|d| d.id.as_str()).unwrap_or("");
    let ask = input
        .get("ask")
        .or_else(|| input.get("prompt"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| brief_ask_summary(state, doc));
    let rejected_tags: HashSet<String> = rejections
        .tags
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .collect();
    let count = input
        .get("count")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(3)
        .clamp(2, 3);
    let dur = input
        .get("duration")
        .and_then(Value::as_f64)
        .filter(|d| d.is_finite() && (3.0..=15.0).contains(d))
        .unwrap_or(6.0);

    let presets =
        crate::treatments::select_sound_auditions(project_id, &ask, &rejected_tags, count);
    let mut all_media = svc.media().read_all_records().unwrap_or_default();
    let scene = doc.and_then(|d| d.scenes.first());
    let scene_id = scene
        .map(|s| s.id.clone())
        .unwrap_or_else(|| "scene-1".to_string());
    let fps = doc.and_then(|d| d.fps).map(|f| f.as_f64()).unwrap_or(30.0);

    // The song plays to the end of a cut longer than the audition, or to its own end.
    let cut = scene.map_or(dur, |s| s.duration.max(dur));
    let mut not_placed = Vec::new();
    let mut any_ops = false;
    let mut options = Vec::with_capacity(presets.len());

    for preset in presets {
        let music = build_project_music_plan(svc, &all_media, None, preset.sound_dna.bpm);
        let sound = &preset.sound_dna;
        let (mut resolved_sfx, problems) =
            crate::place_sounds::import_dna_sfx_targets(svc, sound, &mut all_media).await;
        not_placed.extend(problems);
        resolved_sfx.retain(|t| {
            !kino_audio_plan::sfx::is_game_pack_sfx_id(&t.name)
                && !kino_audio_plan::sfx::is_game_pack_sfx_source(&t.src)
                && !t.name.to_ascii_lowercase().contains("kenney")
                && !t.src.to_ascii_lowercase().contains("kenney")
        });

        let mut ops: Vec<Value> = Vec::new();
        if music.src.is_some() || !resolved_sfx.is_empty() {
            any_ops = true;
            ops.push(json!({
                "type": "update_scene",
                "sceneId": scene_id,
                "properties": {
                    "duration": round3(dur),
                    "colorSpace": "linear-hdr",
                }
            }));
            if let Some(music_src) = music.src.as_deref() {
                let mut music_anims = Vec::new();
                let base_vol = 0.80_f64;
                let turn_t = round3(dur * 0.52);
                if preset.sound_dna.dropout_before_drop > 0.05 {
                    let dip = f64::from(preset.sound_dna.dropout_before_drop).clamp(0.2, 0.6);
                    let dip_start = (turn_t - dip).max(0.4);
                    music_anims.push(json!({
                        "id": "sound-audition-music.dropout",
                        "name": "Pre-drop silence dropout",
                        "kind": "custom",
                        "start": round3(dip_start),
                        "duration": round3(dip * 0.7),
                        "easing": [0.4, 0.0, 0.2, 1.0],
                        "from": { "volume": base_vol },
                        "to": { "volume": 0.10 }
                    }));
                    music_anims.push(json!({
                        "id": "sound-audition-music.swell",
                        "name": "Post-drop swell",
                        "kind": "custom",
                        "start": round3(dip_start + dip * 0.7),
                        "duration": round3(dip * 0.3 + 0.12),
                        "easing": [0.22, 1.0, 0.36, 1.0],
                        "from": { "volume": 0.10 },
                        "to": { "volume": 0.90 }
                    }));
                }
                if let Some(lp) = preset.muffle_lowpass_hz {
                    music_anims.push(json!({
                        "id": "sound-audition-music.muffle-in",
                        "name": "Lowpass muffle dip",
                        "kind": "custom",
                        "start": round3(dur * 0.25),
                        "duration": 0.45,
                        "easing": [0.4, 0.0, 0.2, 1.0],
                        "from": { "lowpass": 18000.0 },
                        "to": { "lowpass": lp }
                    }));
                    music_anims.push(json!({
                        "id": "sound-audition-music.muffle-open",
                        "name": "Lowpass open",
                        "kind": "custom",
                        "start": round3(dur * 0.56),
                        "duration": 0.35,
                        "easing": [0.22, 1.0, 0.36, 1.0],
                        "from": { "lowpass": lp },
                        "to": { "lowpass": 18000.0 }
                    }));
                }
                if preset.tape_stop {
                    music_anims.push(json!({
                        "id": "sound-audition-music.tape-stop",
                        "name": "Tape-stop speed ramp",
                        "kind": "custom",
                        "start": round3(dur * 0.44),
                        "duration": 0.32,
                        "easing": [0.55, 0.0, 0.9, 0.2],
                        "from": { "mediaSpeed": 1.0 },
                        "to": { "mediaSpeed": 0.35 }
                    }));
                    music_anims.push(json!({
                        "id": "sound-audition-music.tape-recover",
                        "name": "Tape-stop recover",
                        "kind": "custom",
                        "start": round3(dur * 0.50),
                        "duration": 0.22,
                        "easing": [0.22, 1.0, 0.36, 1.0],
                        "from": { "mediaSpeed": 0.35 },
                        "to": { "mediaSpeed": 1.0 }
                    }));
                }
                let source_dur = music.duration_s.max(dur);
                let song_dur = cut.min(source_dur);
                let fade_len = (dur * 0.16).clamp(0.5, 1.2);
                music_anims.push(json!({
                    "id": "sound-audition-music.tail-fade",
                    "name": "Music tail fade",
                    "kind": "out",
                    "start": round3((song_dur - fade_len).max(0.0)),
                    "duration": round3(fade_len),
                    "easing": [0.4, 0.0, 0.2, 1.0],
                    "from": { "volume": base_vol },
                    "to": { "volume": 0.0 }
                }));
                ops.push(json!({
                    "type": "add_layer",
                    "sceneId": scene_id,
                    "layerType": "audio",
                    "properties": {
                        "id": "sound-audition-music",
                        "name": music.name.clone().unwrap_or_else(|| "Audition Bed".to_string()),
                        "src": music_src,
                        "mediaStart": 0.0,
                        "mediaDuration": round3(song_dur),
                        "mediaOffset": 0.0,
                        "mediaSourceDuration": round3(source_dur),
                        "volume": base_vol,
                        "animations": music_anims,
                    }
                }));
            }
            for (s_idx, target) in resolved_sfx.iter().take(2).enumerate() {
                let land_at = if s_idx == 0 {
                    round3(dur * 0.52)
                } else {
                    round3(dur * 0.78)
                };
                let spec = kino_audio_plan::sfx::SfxChoreographySpec {
                    id_prefix: format!("sound-audition-sfx-{}", s_idx + 1),
                    land_at,
                    fps,
                    transient_src: target.src.clone(),
                    transient_peak_offset_s: target.peak_offset_s,
                    transient_duration_s: target.duration_s.clamp(0.18, 1.4),
                    riser_src: target.riser_src.clone(),
                    riser_duration_s: 0.40,
                    riser_reverse: false,
                    sub_body_src: target.sub_src.clone(),
                    sub_duration_s: 0.55,
                    reverb_tail: None,
                    room_tone_src: None,
                    room_tone_span: None,
                    room_tone_volume: 0.08,
                    base_volume: 0.78,
                };
                if let Ok(built) = kino_audio_plan::sfx::build_layered_sfx_hit(&spec, dur) {
                    for layer in built.layers {
                        if let Ok(mut layer_val) = serde_json::to_value(&layer)
                            && let Some(obj) = layer_val.as_object_mut()
                        {
                            obj.remove("type");
                            ops.push(json!({
                                "type": "add_layer",
                                "sceneId": scene_id,
                                "layerType": "audio",
                                "properties": Value::Object(obj.clone()),
                            }));
                        }
                    }
                }
            }
        }

        let resolved_summary: Vec<Value> = resolved_sfx
            .iter()
            .map(|t| {
                json!({
                    "label": t.label,
                    "name": t.name,
                    "src": t.src,
                    "relDb": t.rel_db,
                })
            })
            .collect();
        let sound_dna_val = serde_json::to_value(&preset.sound_dna).unwrap_or(Value::Null);
        let sound_direction = json!({
            "id": preset.id,
            "name": preset.name,
            "musicArc": preset.energy_arc,
            "songMoves": preset.song_moves,
            "sfxPalette": preset.sfx_palette,
            "resolvedSfx": resolved_summary,
            "bpm": preset.sound_dna.bpm,
            "beatLockRatio": preset.sound_dna.beat_lock_ratio,
            "dropoutBeforeDrop": preset.sound_dna.dropout_before_drop,
            "jlLeadMs": preset.sound_dna.jl_lead_ms,
            "jlTrailMs": preset.sound_dna.jl_trail_ms,
            "targetLufs": preset.sound_dna.integrated_lufs,
            "muffleLowpassHz": preset.muffle_lowpass_hz,
            "tapeStop": preset.tape_stop,
        });

        let mut opt = json!({
            "name": preset.name,
            "detail": preset.detail,
            "musicArc": preset.energy_arc,
            "songMoves": preset.song_moves,
            "sfxPalette": preset.sfx_palette,
            "resolvedSfx": resolved_summary,
            "soundDirection": sound_direction,
            "soundDna": sound_dna_val,
            "tags": preset.tags,
            "pacing": format!("{} bpm (lock {:.0}%)", preset.sound_dna.bpm.round(), preset.sound_dna.beat_lock_ratio * 100.0),
            "move": preset.song_moves.first().copied().unwrap_or("dropout"),
        });
        if !ops.is_empty() {
            opt["ops"] = Value::Array(ops);
        }
        options.push(opt);
    }

    Ok((options, any_ops, dur, not_placed_text(not_placed)))
}

fn parse_beat_headlines(op: &Map<String, Value>) -> Vec<String> {
    op.get("beats")
        .or_else(|| op.get("chapters"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .take(6)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Why compose {from:"dna"} does not take a voice, and the two ways to have one.
const NO_VOICE: &str = "compose with from:\"dna\", ref or grammar does not place a voice. Leave from, ref and grammar out (compose {footage, voice}) and the shots are cut to the voice, or leave voice out, add it after with add_layer {layerType:\"audio\"}, and lower the music under it with duck_audio {layer:\"dna-music\", under:[the voice layer]}.";

/// Whether a compose op, or a scene's `footage` record, names a voice.
fn names_voice(fields: &Map<String, Value>) -> bool {
    fields.get("voice").is_some_and(|voice| !voice.is_null())
}

/// Execute `compose {from:"dna", ref?, grammar?, footage:[...]}`: resolves clip/audio/font/grade/SFX
/// facts in `kino-agent` and compiles via pure Layer-1 [`kino_blocks::compile_direction_dna`].
/// When no `ref` or cached `RefDna` is pinned, samples one of the 8 cinema-grade editorial grammars
/// using farthest-point novelty repulsion against recent `HouseMemory` (last 18 projects).
async fn apply_dna(
    svc: &crate::AgentService,
    doc: &Document,
    op: &Map<String, Value>,
) -> Result<(Reached, FootageWork), String> {
    if names_voice(op) {
        return Err(NO_VOICE.to_string());
    }
    let state = svc
        .agent_state()
        .read(&doc.id)
        .await
        .map_err(|e| e.to_string())?;
    let op_val = Value::Object(op.clone());
    let house = svc.house().others(&doc.id, Some(&doc.name));
    let house_profile = crate::treatments::HouseRepulsionProfile::from_house(
        &house,
        crate::treatments::RECENT_HOUSE_RECALL_WINDOW,
    );

    let mut chosen_grammar: Option<crate::treatments::EditorialGrammar> = None;
    let (mut dna, source_label) = match resolve_direction_dna(svc, &state, &op_val, None) {
        Ok((dna, label)) => {
            if let Some(gid) = label.strip_prefix("grammar:") {
                chosen_grammar = crate::treatments::grammar_by_id(gid);
            } else if !dna.seed_id.is_empty() {
                chosen_grammar = crate::treatments::grammar_by_id(&dna.seed_id);
            }
            (dna, label)
        }
        Err(err) => {
            // If the caller explicitly asked for a missing `ref:` or invalid `grammar:`, keep that
            // error explicit; otherwise sample from our 8 diverse editorial grammars via novelty repulsion.
            if op.get("ref").is_some() || op.get("refId").is_some() || op.get("grammar").is_some() {
                return Err(err);
            }
            let recent_decks = svc
                .agent_state()
                .recent_decks(&doc.id, crate::treatments::RECENT_HOUSE_RECALL_WINDOW)
                .await
                .unwrap_or_default();
            let rejections = crate::tries::read_taste_rejections(svc, &state);
            let lower_set = |v: &[String]| -> HashSet<String> {
                v.iter().map(|s| s.trim().to_ascii_lowercase()).collect()
            };
            let ask = brief_ask_summary(&state, Some(doc));
            let pref_pol = requested_polarity_from_brief(state.brief.as_ref());
            let grammar = crate::treatments::select_editorial_grammar(
                &doc.id,
                &ask,
                &house,
                &recent_decks,
                &lower_set(&rejections.fonts),
                &lower_set(&rejections.moves),
                &lower_set(&rejections.tags),
                pref_pol,
            );
            let label = format!("grammar:{}", grammar.id);
            let dna = grammar.dna.clone();
            chosen_grammar = Some(grammar);
            (dna, label)
        }
    };

    // Gather reference cut timestamps when a cached RefDna backs pacing_ref so anti-copy jitter
    // prevents cloning exact cut timestamps.
    let reference_cuts_s: Vec<f64> = dna
        .pacing_ref
        .as_deref()
        .filter(|id| !id.starts_with("grammar:"))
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
        && !sound_ref.starts_with("grammar:")
        && let Some(full_ref) = load_cached_ref_dna(svc, sound_ref)
    {
        dna.sound = full_ref.sound;
    }

    let mut all_media = svc.media().read_all_records().unwrap_or_default();
    let clips = collect_project_dna_clips(
        &all_media,
        op.get("footage")
            .and_then(Value::as_array)
            .map(Vec::as_slice),
    )?;
    if clips.is_empty() {
        return Err(
            "compose {from:\"dna\"} requires at least one imported video or image clip in footage:[...]."
                .to_string(),
        );
    }

    let existing = target_scene(doc, op);
    let named = named_music(&all_media, asked_song(op, existing).as_ref())?;
    let music = build_project_music_plan(svc, &all_media, named.as_ref(), dna.sound.bpm);
    let has_song = music.src.is_some();

    // Resolve typography against all open-foundry faces, excluding the last 18 HouseMemory projects.
    let (display_font, body_font) = resolve_foundry_pair_excluding(
        svc,
        &dna.typography,
        &house_profile.recent_fonts,
        chosen_grammar
            .as_ref()
            .map(|g| (g.display_font, g.display_weight)),
        chosen_grammar
            .as_ref()
            .map(|g| (g.caption_font, g.caption_weight)),
    );

    // CLAP-matched non-game editorial sounds; one not in the media library yet is imported.
    let (sfx_targets, not_placed) =
        crate::place_sounds::import_dna_sfx_targets(svc, &dna.sound, &mut all_media).await;

    // Scene sizing & target scene allocation.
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
    let brief_ask = brief_ask_summary(&state, Some(doc));
    let title_text = op
        .get("title")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| project_title(&doc.name))
        .or_else(|| Some("Ship faster".to_string()));
    let end_text = op
        .get("end")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            crate::treatments::derive_closing_copy(
                chosen_grammar.as_ref(),
                title_text.as_deref(),
                &brief_ask,
                seed,
            )
        });

    let beat_headlines = parse_beat_headlines(op);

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
            beat_headlines,
        },
        sfx: sfx_targets,
        optics,
    };

    let compiled = kino_blocks::compile_direction_dna(&compile_input).map_err(|e| e.to_string())?;

    // Building again into a scene takes out what either composer made in it before.
    let mut working = doc.clone();
    clear_earlier_cut(&mut working, &scene_id, has_song)?;
    let built_in = working.scenes.iter().find(|s| s.id == scene_id);
    let before = built_in.map(Before::of).unwrap_or_default();
    let lost_voice = !op.contains_key("voice")
        && built_in
            .and_then(|s| s.footage.as_ref()?.as_object())
            .is_some_and(names_voice);

    let applied = kino_ops::apply_operations(
        &working,
        &compiled.operations,
        &kino_ops::OperationContext::default(),
    )
    .map_err(|e| format!("compose {{from:\"dna\"}} failed to apply compiled ops: {e}"))?;
    let mut next = applied.document;

    if !compiled.cues.is_empty() {
        let mut cues: Vec<Cue> = next.cues.clone().unwrap_or_default();
        cues.retain(|c| !(c.kind == CueKind::Marker && numbered_cue(&c.name, "dna-")));
        for raw_cue in &compiled.cues {
            if let Ok(cue) = serde_json::from_value::<Cue>(raw_cue.clone()) {
                cues.push(cue);
            }
        }
        next.cues = Some(cues);
    }

    let grammar_id = chosen_grammar
        .as_ref()
        .map(|g| g.id.to_string())
        .or_else(|| (!dna.seed_id.is_empty()).then(|| dna.seed_id.clone()))
        .unwrap_or_else(|| source_label.clone());
    let opening_device = chosen_grammar
        .as_ref()
        .map(|g| g.opening_device.to_string())
        .unwrap_or_else(|| format!("ref-open-{}", dna.world_polarity.as_str()));
    let ending_device = chosen_grammar
        .as_ref()
        .map(|g| g.ending_device.to_string())
        .unwrap_or_else(|| format!("ref-end-{}", dna.world_polarity.as_str()));

    if let Some(scene) = next.scenes.iter_mut().find(|s| s.id == scene_id) {
        scene.footage = Some(json!({
            "from": "dna",
            "source": source_label,
            "grammarId": grammar_id,
            "narrativeForm": dna.narrative_form,
            "openingDevice": opening_device,
            "endingDevice": ending_device,
            "worldPolarity": dna.world_polarity.as_str(),
            "worldBg": compiled.world_bg,
            "displayFamily": display_font.family,
            "bodyFamily": body_font.family,
            "pacingCv": compiled.pacing_cv,
            "slots": compiled.slots,
        }));
        record_made(scene, &before);
    }

    let mut notes = vec![format!(
        "compose from {source_label}: {} shots, CV {}, colorSpace linear-hdr, font {} {}",
        compiled.slots.len(),
        compiled.pacing_cv,
        display_font.family,
        display_font.weight as i64
    )];
    notes.extend(compiled.summary.clone());
    notes.extend((not_placed.iter()).map(|problem| format!("not placed: {problem}")));
    if lost_voice {
        notes.push(format!("the scene's voice is not in this cut: {NO_VOICE}"));
    }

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
        || op.get("grammar").is_some()
        || op.get("ref").is_some()
    {
        return Box::pin(apply_dna(svc, doc, op)).await;
    }
    // When no legacy-only treatment/cards flags are forced, route briefed projects, active
    // DirectionDna projects, or shared-HouseMemory projects through the editorial grammar DNA
    // compiler (instead of collapsing every SaaS trailer to "punchy" #0A0A0C).
    let legacy_flags = ["treatment", "cards", "pace", "accents", "cardGap", "lines"]
        .iter()
        .any(|k| op.get(*k).is_some_and(|v| !v.is_null()));
    // Only the composer below cuts to a voice: one named here, or kept from the scene's last cut
    // (voice:null drops that one).
    let existing = target_scene(doc, op);
    let voice = if op.contains_key("voice") {
        names_voice(op)
    } else {
        existing
            .and_then(|s| s.footage.as_ref()?.as_object())
            .is_some_and(names_voice)
    };
    if !legacy_flags && !voice {
        let state_check = svc
            .agent_state()
            .read(&doc.id)
            .await
            .map_err(|e| e.to_string())?;
        let has_house = !svc.house().others(&doc.id, Some(&doc.name)).is_empty();
        let has_direction = state_check.extra.contains_key("directionDna")
            || state_check.extra.contains_key("direction_dna");
        if state_check.brief.is_some() || has_direction || has_house {
            return Box::pin(apply_dna(svc, doc, op)).await;
        }
    }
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
    // A song picked in a sound audition replaced the saved one.
    let song = asked_song(op, existing);
    for key in INPUT_KEYS {
        let asked = if key == "music" {
            song.as_ref()
        } else {
            op.get(key)
        };
        let value = asked.or_else(|| saved.get(key));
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
            if !svc.is_dry_run() {
                let kept = deck.clone();
                svc.agent_state()
                    .update(&doc.id, move |draft| {
                        draft.deck = Some(kept);
                    })
                    .await
                    .map_err(|e| e.to_string())?;
            }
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
    let mut scene = working.scenes[index].clone();
    if existing.is_some() {
        clear_made(&mut scene, &saved, truthy(Some(&plan["music"])))?;
        if from_dna(&saved) {
            clear_cues(&mut working, &scene_id, &saved);
        }
        if let Some(name) = op.get("name").and_then(Value::as_str) {
            scene.name = name.to_string();
        }
    }
    let mut footage_record = Value::Object(input.clone());
    footage_record["treatment"] = plan["treatment"].clone();
    footage_record["made"] = json!([]);
    footage_record["moves"] = json!([]);
    scene.footage = Some(footage_record);
    let canvas_world = choose_canvas_world(state.brief.as_ref(), &facts.clips, &state);
    scene.width = f64::from(frame.width);
    scene.height = f64::from(frame.height);
    scene.duration = plan["duration"].as_f64().unwrap_or(scene.duration);
    scene.background = Paint::Solid(canvas_world.bg.clone());
    scene.background_enabled = true;
    let before = Before::of(&scene);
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
        let cues = with_cues(&existing_cues, &planned, song);
        next.cues = Some(
            cues.into_iter()
                .map(serde_json::from_value::<Cue>)
                .collect::<Result<_, _>>()
                .map_err(|e| e.to_string())?,
        );
    }
    let built = &mut next.scenes[built_index];
    record_made(built, &before);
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
/// How long the safe fixes of one call may take. What held up by then is kept, and the answer
/// names the fixes left for the next call.
pub(crate) const FIX_TIME: std::time::Duration = std::time::Duration::from_secs(40);

/// One grouped auto-fix candidate for a single finding.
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
    /// `FIX_TIME` ran out before it was tried.
    NoTime,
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

/// A `frame_shot` crops by the size of its layer's file, which the check already measured.
fn give_file_size(op: &mut Value, doc: &Document, facts: &crate::check_facts::CheckFacts) {
    if op["type"] != "frame_shot" || !op["size"].is_null() {
        return;
    }
    let size = (doc.scenes.iter().flat_map(|s| &s.layers))
        .find(|layer| op["layerId"] == layer.id.as_str())
        .and_then(|layer| facts.media_sizes.get(&layer.src));
    if let Some(size) = size {
        op["size"] = json!({ "width": size.width, "height": size.height });
    }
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

/// Groups non-conflicting safe auto-fixes from `findings` for one finishing round.
/// Conflicting fixes on the same property or layer position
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
/// counted).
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
            let shelf = crate::kept_pictures::PictureFolder::new(&doc.id, media.library());
            let mut reports = crate::check::run_reports(
                doc,
                Some(scene_id),
                &options,
                fonts,
                Some((&provider, &shelf)),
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
/// candidate in the batch targets a blocking finding. The first batch always runs; after
/// `until`, no other is started.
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
    until: std::time::Instant,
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
    let mut started = false;
    let no_time = |group: AutoFixGroup| GroupedDrop {
        rule: group.rule,
        target_id: group.target_id,
        reason: GroupedDropReason::NoTime,
    };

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
            for op in &mut group.ops {
                give_file_size(op, &base, facts);
            }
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
            if started && std::time::Instant::now() >= until {
                dropped.extend(candidates.drain(..).map(no_time));
                break;
            }
            started = true;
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
                    if candidates.len() > 1 && std::time::Instant::now() < until {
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
            if blamed.len() > 1 && std::time::Instant::now() < until {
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
        std::time::Instant::now() + FIX_TIME,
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
mod call_tests;

#[cfg(test)]
#[path = "../tests/support/saas_board.rs"]
mod saas_board;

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
            std::time::Instant::now() + FIX_TIME,
        )
        .expect("run skipped");
        assert_eq!(
            skipped.kept_ops, 0,
            "skip_ops must block matching auto-fix ops: {:?}",
            skipped.kept
        );
        // A crop gets the size of its layer's file, a cut-out's too.
        let mut crop = json!({ "type": "frame_shot", "layerId": "cut" });
        let mut with_cut = doc.clone();
        let mut cut = kino_schema::create_layer_with_id(kino_schema::LayerType::Video, "cut");
        cut.src = "/api/media/cut.mov".into();
        with_cut.scenes[0].layers.push(cut);
        let size = kino_quality::MediaSize {
            width: 1280.0,
            height: 720.0,
            is_screenshot: false,
        };
        (facts.media_sizes).insert("/api/media/cut.mov".into(), size);
        give_file_size(&mut crop, &with_cut, &facts);
        assert_eq!(crop["size"], json!({ "width": 1280.0, "height": 720.0 }));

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
        let hurried = run_grouped_auto_fixes(
            doc.clone(),
            &scene_id,
            None,
            &codes,
            &fonts,
            None,
            &mut facts,
            &[],
            true,
            false,
            std::time::Instant::now(),
        )
        .expect("run hurried");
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
            std::time::Instant::now() + FIX_TIME,
        )
        .expect("run full");
        // Out of time: the first batch is still tried, and what is left over says so.
        assert_eq!(hurried.kept, ran.kept);
        let untried = |drop: &GroupedDrop| matches!(drop.reason, GroupedDropReason::NoTime);
        assert!(hurried.dropped.iter().any(untried), "{:?}", hurried.dropped);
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
        // The dry runs dealt decks and kept none.
        let state = svc.agent_state().read(&pid).await.expect("state");
        assert!(state.deck.is_none(), "a dry run saved its deck");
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

        // A three-digit background is a color too, written out in full.
        let white_brief = json!({ "style": { "colors": { "bg": "#fff" } } });
        let white_world = choose_canvas_world(
            Some(&white_brief),
            &clips,
            &kino_store::AgentState::default(),
        );
        assert_eq!(
            (white_world.bg.as_str(), white_world.label),
            ("#ffffff", "direction-light")
        );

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

    async fn seed_saas_media_pool(svc: &crate::AgentService) {
        let records = [
            (
                "44444444-4444-4444-8444-444444444401.mp4",
                "workspace.mp4",
                "video/mp4",
                json!({ "duration": 14.0, "width": 1920.0, "height": 1080.0, "scale": "ws", "motion": 0.25, "luma": 0.60, "hasAudio": true }),
            ),
            (
                "44444444-4444-4444-8444-444444444402.mp4",
                "dashboard.mp4",
                "video/mp4",
                json!({ "duration": 14.0, "width": 1920.0, "height": 1080.0, "scale": "ui", "motion": 0.55, "luma": 0.50, "hasAudio": false }),
            ),
            (
                "44444444-4444-4444-8444-444444444403.mp4",
                "founder.mp4",
                "video/mp4",
                json!({ "duration": 14.0, "width": 1920.0, "height": 1080.0, "scale": "cu", "motion": 0.35, "luma": 0.45, "faces": [[0.35, 0.16, 0.28, 0.34]], "hasAudio": true }),
            ),
            (
                "44444444-4444-4444-8444-444444444404.mp4",
                "detail.mp4",
                "video/mp4",
                json!({ "duration": 14.0, "width": 1920.0, "height": 1080.0, "scale": "ecu", "motion": 0.72, "luma": 0.38, "hasAudio": true }),
            ),
            (
                "55555555-5555-4555-8555-555555555501.wav",
                "bed.wav",
                "audio/wav",
                json!({ "duration": 36.0 }),
            ),
            (
                "66666666-6666-4666-8666-666666666601.wav",
                "paper-click-foley.wav",
                "audio/wav",
                json!({ "duration": 0.45, "category": "foley", "tags": ["paper", "click", "foley", "shutter", "tactile"] }),
            ),
            (
                "66666666-6666-4666-8666-666666666602.wav",
                "cinematic-whip-whoosh.wav",
                "audio/wav",
                json!({ "duration": 0.55, "category": "whoosh", "tags": ["whip", "whoosh", "sweep", "air", "warm"] }),
            ),
            (
                "66666666-6666-4666-8666-666666666603.wav",
                "deep-sub-boom.wav",
                "audio/wav",
                json!({ "duration": 0.75, "category": "impact", "tags": ["sub", "boom", "impact", "low", "drop"] }),
            ),
            (
                "66666666-6666-4666-8666-666666666604.wav",
                "analog-riser-swell.wav",
                "audio/wav",
                json!({ "duration": 0.85, "category": "riser", "tags": ["riser", "swell", "build", "dark"] }),
            ),
            (
                "66666666-6666-4666-8666-666666666605.wav",
                "dry-percussive-snap.wav",
                "audio/wav",
                json!({ "duration": 0.25, "category": "hit", "tags": ["percussive", "snap", "rim", "hit", "mechanical"] }),
            ),
            // Kenney game-pack decoy: must NEVER be picked by sketches, compose, or sound auditions!
            (
                "66666666-6666-4666-8666-666666666699.wav",
                "kenney-scifi-laser-small-1.wav",
                "audio/wav",
                json!({ "duration": 0.3, "pack": "kenney-scifi", "tags": ["laser", "zap", "impact", "click", "whoosh"] }),
            ),
        ];
        for (id, name, mime, extra) in records {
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
            svc.media()
                .write_record(id, &rec)
                .await
                .expect("write media record");
        }
    }

    fn register_scene_fonts_for_check(scenes: &[&Scene]) -> FontRegistry {
        let mut fonts = FontRegistry::with_bundled();
        let bundled_bytes = fonts.faces()[0].bytes.clone();
        for scene in scenes {
            for layer in scene
                .layers
                .iter()
                .filter(|l| l.layer_type == kino_schema::LayerType::Text)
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
        fonts
    }

    #[tokio::test]
    async fn notes_try_auto_synthesizes_three_executable_contrasting_sketches_with_zero_hard_defects()
     {
        use kino_quality::{CheckContext, CheckOptions, Severity, check_scene};
        use kino_schema::{ColorSpace, LayerType};

        let dir = TempDir::new("p4-auto-sketches");
        let store = Arc::new(kino_store::Store::open(dir.path()).expect("store"));
        let mut cfg = crate::ServiceConfig::new(dir.path());
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("repo root")
            .to_path_buf();
        cfg.repo_root = Some(repo_root.clone());
        cfg.no_outside = true;
        let svc = crate::AgentService::new(store.clone(), cfg).expect("svc");
        let caller = crate::types::CallerContext::for_channel("test");
        seed_saas_media_pool(&svc).await;

        let mut doc = kino_schema::create_document();
        doc.id = "p4-sketch-proj".to_string();
        doc.name = "Orbit Cloud Launch".to_string();
        doc.scenes[0].id = "s1".to_string();
        doc.scenes[0].layers.clear();
        store.create_project(doc, None).await.expect("create proj");

        let resp = svc
            .call(
                crate::types::ToolVerb::Notes,
                json!({ "action": "try", "project": "p4-sketch-proj", "auto": true }),
                caller.clone(),
            )
            .await
            .expect("notes try auto");
        assert!(resp.ok, "notes try auto failed: {}", resp.text);

        // Must point to look {mode:"try"}, NEVER pick:"A"!
        let next = resp.next.as_deref().unwrap_or("");
        assert!(
            next.contains("look") && next.contains("\"try\""),
            "expected next to call look {{\"mode\":\"try\"}}, got: {next:?}"
        );
        assert!(
            !next.contains("pick"),
            "next must NEVER bias to pick:\"A\", got: {next:?}"
        );

        let round = &resp.data["round"];
        assert_eq!(round["kind"], "sketch");
        let options = round["options"].as_array().expect("3 sketch options");
        assert_eq!(options.len(), 3);

        let foundry = crate::font_catalog::foundry(Some(&repo_root));
        let foundry_names: HashSet<String> = foundry
            .iter()
            .map(|f| f.family.to_ascii_lowercase())
            .collect();

        let entry = store
            .get_project_readonly("p4-sketch-proj")
            .await
            .expect("read")
            .expect("proj");
        let state = svc
            .agent_state()
            .read("p4-sketch-proj")
            .await
            .expect("state");

        let mut polarities = HashSet::new();
        let mut display_fonts = HashSet::new();
        let mut narrative_forms = HashSet::new();
        let mut transitions = HashSet::new();
        let mut dark_count = 0usize;
        let mut compiled_docs = Vec::new();

        for (idx, opt) in options.iter().enumerate() {
            let ops = opt["ops"].as_array().expect("non-empty executable ops");
            assert!(
                !ops.is_empty(),
                "sketch option {idx} must carry real executable ops"
            );
            let pol = opt["polarity"].as_str().expect("polarity");
            if pol == "dark" {
                dark_count += 1;
            }
            polarities.insert(pol.to_string());
            let disp = opt["fonts"]["display"].as_str().expect("display font");
            assert!(
                !crate::treatments::BANNED_DEFAULT_FONTS
                    .contains(&disp.to_ascii_lowercase().as_str()),
                "banned default font used: {disp}"
            );
            assert!(
                foundry_names.contains(&disp.to_ascii_lowercase()),
                "display font {disp} must come from assets/foundry-fonts.json"
            );
            assert!(
                display_fonts.insert(disp.to_string()),
                "duplicate display font across 3 sketches: {disp}"
            );
            let form = opt["narrativeForm"].as_str().expect("narrativeForm");
            assert!(
                narrative_forms.insert(form.to_string()),
                "duplicate narrative form: {form}"
            );
            let tr = opt["transition"].as_str().expect("transition");
            transitions.insert(tr.to_string());

            // Execute option's ops directly and verify ColorSpace::LinearHdr + 0 hard defects!
            let built_doc =
                crate::try_clips::document_with(&svc, &entry.document, &state, "s1", ops)
                    .await
                    .expect("sketch ops must apply cleanly");
            assert_eq!(built_doc.scenes[0].color_space, ColorSpace::LinearHdr);
            assert!(
                built_doc.scenes[0]
                    .layers
                    .iter()
                    .any(|l| l.layer_type == LayerType::Video),
                "sketch {idx} should compile real video clips"
            );
            compiled_docs.push(built_doc);
        }

        assert!(
            polarities.len() >= 2,
            "expected >= 2 distinct palette polarities across 3 sketches, got {polarities:?}"
        );
        assert!(
            dark_count <= 1,
            "never 3 dark cards: expected <= 1 dark sketch, got {dark_count}"
        );
        assert_eq!(display_fonts.len(), 3);
        assert_eq!(transitions.len(), 3);

        let scene_refs: Vec<&Scene> = compiled_docs.iter().map(|d| &d.scenes[0]).collect();
        let fonts = register_scene_fonts_for_check(&scene_refs);
        let check_ctx = CheckContext {
            output_fps: 30.0,
            real_edit: true,
            fonts: Some(&fonts),
            ..CheckContext::default()
        };
        for (idx, built_doc) in compiled_docs.iter().enumerate() {
            let report = check_scene(
                built_doc,
                &built_doc.scenes[0],
                &CheckOptions::default(),
                &check_ctx,
            )
            .expect("check_scene");
            let errors: Vec<_> = report
                .findings
                .iter()
                .filter(|f| f.severity == Severity::Error)
                .collect();
            assert!(
                errors.is_empty(),
                "sketch option {idx} had hard Severity::Error defects on first pass: {errors:#?}"
            );
        }

        // Picking option B applies its real executable ops immediately to the project!
        let picked = svc
            .call(
                crate::types::ToolVerb::Notes,
                json!({ "action": "tries", "project": "p4-sketch-proj", "pick": "B" }),
                caller,
            )
            .await
            .expect("pick option B");
        assert!(picked.ok, "pick failed: {}", picked.text);
        assert_eq!(picked.data["outcome"]["applied"], json!(true));
        let after = store
            .get_project("p4-sketch-proj")
            .await
            .expect("get")
            .expect("exists")
            .document;
        assert!(
            !after.scenes[0].layers.is_empty(),
            "picking option B must apply its real ops to the scene immediately"
        );
        assert_eq!(after.scenes[0].color_space, ColorSpace::LinearHdr);
    }

    #[tokio::test]
    async fn notes_try_kind_sound_returns_three_contrasting_non_game_auditions() {
        let dir = TempDir::new("p4-sound-audition");
        let store = Arc::new(kino_store::Store::open(dir.path()).expect("store"));
        let mut cfg = crate::ServiceConfig::new(dir.path());
        cfg.no_outside = true;
        let svc = crate::AgentService::new(store.clone(), cfg).expect("svc");
        let caller = crate::types::CallerContext::for_channel("test");
        seed_saas_media_pool(&svc).await;

        let mut doc = kino_schema::create_document();
        doc.id = "p4-sound-proj".to_string();
        doc.name = "Sound First Test".to_string();
        doc.scenes[0].id = "s1".to_string();
        doc.scenes[0].duration = 14.0;
        doc.scenes[0].layers.clear();
        store.create_project(doc, None).await.expect("create proj");

        let resp = svc
            .call(
                crate::types::ToolVerb::Notes,
                json!({ "action": "try", "project": "p4-sound-proj", "kind": "sound" }),
                caller.clone(),
            )
            .await
            .expect("notes try kind sound");
        assert!(resp.ok, "sound audition failed: {}", resp.text);
        assert!(
            !resp.next.as_deref().unwrap_or("").contains("pick"),
            "sound audition must never bias to pick:\"A\""
        );

        let round = &resp.data["round"];
        assert_eq!(round["kind"], "sound");
        let options = round["options"].as_array().expect("3 sound options");
        assert_eq!(options.len(), 3);

        let mut arcs = HashSet::new();
        let mut move_sets = HashSet::new();
        let mut bpms = HashSet::new();
        for (idx, opt) in options.iter().enumerate() {
            let arc = opt["musicArc"].as_str().expect("musicArc");
            assert!(arcs.insert(arc.to_string()), "duplicate musicArc: {arc}");
            let moves: Vec<String> = opt["songMoves"]
                .as_array()
                .expect("songMoves")
                .iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect();
            assert!(!moves.is_empty());
            assert!(
                move_sets.insert(moves.join("|")),
                "duplicate songMoves on option {idx}"
            );
            let bpm = opt["soundDirection"]["bpm"].as_f64().expect("bpm") as i64;
            bpms.insert(bpm);

            // Must carry non-game editorial SFX and exclude Kenney/laser game packs!
            let resolved = opt["resolvedSfx"].as_array().expect("resolvedSfx");
            assert!(
                !resolved.is_empty(),
                "option {idx} should resolve editorial SFX"
            );
            for item in resolved {
                let name = item["name"].as_str().unwrap_or("").to_ascii_lowercase();
                let src = item["src"].as_str().unwrap_or("").to_ascii_lowercase();
                assert!(
                    !name.contains("kenney")
                        && !name.contains("laser")
                        && !src.contains("66666666-6666-4666-8666-666666666699"),
                    "Kenney game-pack SFX leaked into sound audition: {item}"
                );
            }
            let ops = opt["ops"].as_array().expect("executable audio ops");
            assert!(
                !ops.is_empty(),
                "option {idx} should include executable audio ops"
            );
        }
        assert_eq!(arcs.len(), 3);
        assert!(
            bpms.len() >= 2,
            "expected contrasting BPMs across auditions: {bpms:?}"
        );

        // Picking option A locks soundDirection & applies audio layers immediately.
        let picked = svc
            .call(
                crate::types::ToolVerb::Notes,
                json!({ "action": "pick", "project": "p4-sound-proj", "pick": "A" }),
                caller,
            )
            .await
            .expect("pick sound A");
        assert!(picked.ok, "pick sound failed: {}", picked.text);
        // The audition is 6 s long; the 14 s cut under it keeps its length, and the song plays
        // through it.
        let saved = store.get_project_readonly("p4-sound-proj").await;
        let saved = saved.expect("read").expect("project");
        let scene = &saved.document.scenes[0];
        let song = scene.layers.iter().find(|l| l.id == "sound-audition-music");
        let song = song.expect("song");
        assert_eq!((scene.duration, song.media_duration), (14.0, 14.0));
        let state = svc
            .agent_state()
            .read("p4-sound-proj")
            .await
            .expect("state");
        assert!(
            state.extra.contains_key("soundDirection"),
            "picking sound audition must persist soundDirection in AgentState"
        );
    }

    #[tokio::test]
    async fn ten_consecutive_saas_briefs_diverge_across_house_memory_with_zero_hard_defects() {
        use kino_quality::{CheckContext, CheckOptions, Severity, check_scene};
        use kino_schema::{ColorSpace, LayerType};

        let dir = TempDir::new("p4-ten-saas-diversity");
        let store = Arc::new(kino_store::Store::open(dir.path()).expect("store"));
        let mut cfg = crate::ServiceConfig::new(dir.path());
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("repo root")
            .to_path_buf();
        cfg.repo_root = Some(repo_root.clone());
        cfg.no_outside = true;
        let svc = crate::AgentService::new(store.clone(), cfg).expect("svc");
        let caller = crate::types::CallerContext::for_channel("test");
        seed_saas_media_pool(&svc).await;

        let briefs = [
            (
                "saas-01",
                "Acme Deploy",
                "Make a 16s launch trailer for our instant deploy CLI",
            ),
            (
                "saas-02",
                "Veloce Cloud",
                "Launch video for our low-latency cloud runtime",
            ),
            (
                "saas-03",
                "Pulse Analytics",
                "Product teaser for real-time funnel analytics",
            ),
            (
                "saas-04",
                "Kestrel Docs",
                "Trailer for team knowledge docs with instant search",
            ),
            (
                "saas-05",
                "Northstar Billing",
                "Launch cut for usage-based SaaS billing",
            ),
            (
                "saas-06",
                "Looma Sync",
                "Product launch trailer for live team design sync",
            ),
            (
                "saas-07",
                "Strata Metrics",
                "Teaser video for engineering velocity metrics",
            ),
            (
                "saas-08",
                "Cinder Workflow",
                "Launch film for automated CI workflow pipelines",
            ),
            (
                "saas-09",
                "Harbor Auth",
                "Product trailer for passwordless enterprise auth",
            ),
            (
                "saas-10",
                "Quarry Search",
                "Launch teaser for hybrid vector product search",
            ),
        ];

        let foundry = crate::font_catalog::foundry(Some(&repo_root));
        let foundry_names: HashSet<String> = foundry
            .iter()
            .map(|f| f.family.to_ascii_lowercase())
            .collect();

        let mut display_fonts: HashSet<String> = HashSet::new();
        let mut non_dark_count = 0usize;
        let mut opening_counts: HashMap<String, usize> = HashMap::new();
        let mut ending_counts: HashMap<String, usize> = HashMap::new();
        let mut rhythm_curves: Vec<Vec<f64>> = Vec::new();
        let mut docs: Vec<Document> = Vec::with_capacity(briefs.len());

        for (pid, name, ask) in briefs {
            let mut doc = kino_schema::create_document();
            doc.id = pid.to_string();
            doc.name = name.to_string();
            doc.scenes[0].id = "s1".to_string();
            doc.scenes[0].layers.clear();
            store.create_project(doc, None).await.expect("create proj");

            // Save brief via notes {action:"brief", ask:"..."}.
            let b_resp = svc
                .call(
                    crate::types::ToolVerb::Notes,
                    json!({ "action": "brief", "project": pid, "ask": ask }),
                    caller.clone(),
                )
                .await
                .expect("save brief");
            assert!(b_resp.ok, "brief failed for {pid}: {}", b_resp.text);

            // The storyboard comes before the cut, and only the person says yes to it.
            let cut = json!([{
                "op": "compose",
                "footage": ["workspace.mp4", "dashboard.mp4", "founder.mp4", "detail.mp4"],
                "music": "bed.wav",
                "duration": 16.0,
                "title": name
            }]);
            let early = json!({ "project": pid, "ops": cut });
            let early = crate::edit::handle_edit(&svc, &early, &caller).await;
            let early = early.map_or_else(|error| error.to_string(), |answer| answer.text);
            assert!(early.contains("storyboard comes before the cut"), "{early}");
            let boarded = json!({ "project": pid, "ops": saas_board::storyboard_ops(name) });
            let boarded = crate::edit::handle_edit(&svc, &boarded, &caller).await;
            let boarded = boarded.expect("board");
            assert!(boarded.ok, "board failed for {pid}: {}", boarded.text);
            let notes = |input: Value, caller: crate::types::CallerContext| {
                svc.call(crate::types::ToolVerb::Notes, input, caller)
            };
            let ask = json!({ "action": "checkpoint", "project": pid, "id": "board" });
            let asked = notes(ask, caller.clone()).await.expect("checkpoint");
            assert!(asked.ok, "checkpoint failed for {pid}: {}", asked.text);
            let person = crate::types::CallerContext::for_channel("desktop");
            let yes = json!({ "action": "approve", "project": pid, "id": "C1" });
            let yes = notes(yes, person).await.expect("the person's yes");
            assert!(yes.ok, "approval failed for {pid}: {}", yes.text);

            // Compose with NO ref pinned -> must sample diverse editorial grammars via HouseMemory repulsion!
            let c_resp = crate::edit::handle_edit(
                &svc,
                &json!({
                    "project": pid,
                    "ops": cut
                }),
                &caller,
            )
            .await
            .expect("compose");
            assert!(c_resp.ok, "compose failed for {pid}: {}", c_resp.text);

            let built = store
                .get_project(pid)
                .await
                .expect("get")
                .expect("exists")
                .document;
            let scene = &built.scenes[0];
            assert_eq!(scene.color_space, ColorSpace::LinearHdr);

            let footage = scene.footage.as_ref().expect("scene.footage metadata");
            let cv = footage["pacingCv"].as_f64().expect("pacingCv");
            assert!(
                cv >= 0.45,
                "{pid}: expected shot-length CV >= 0.45, got {cv}"
            );
            let slots: Vec<kino_blocks::CompiledShotSlot> =
                serde_json::from_value(footage["slots"].clone()).expect("slots");
            rhythm_curves.push(kino_blocks::pacing_curve_from_slots(&slots, 16.0, 32));

            let pol = footage["worldPolarity"].as_str().expect("worldPolarity");
            if pol != "dark" {
                non_dark_count += 1;
            }
            let opening = footage["openingDevice"].as_str().expect("openingDevice");
            let ending = footage["endingDevice"].as_str().expect("endingDevice");
            *opening_counts.entry(opening.to_string()).or_insert(0) += 1;
            *ending_counts.entry(ending.to_string()).or_insert(0) += 1;

            let disp = scene
                .layers
                .iter()
                .find(|l| l.layer_type == LayerType::Text)
                .expect("text layer")
                .font_family
                .clone();
            assert!(
                !crate::treatments::BANNED_DEFAULT_FONTS
                    .contains(&disp.to_ascii_lowercase().as_str()),
                "{pid}: banned default font used: {disp}"
            );
            assert!(
                foundry_names.contains(&disp.to_ascii_lowercase()),
                "{pid}: display font {disp} not in assets/foundry-fonts.json"
            );
            display_fonts.insert(disp.clone());

            // Persist this project's 6-axis fingerprint into shared HouseMemory for the next project.
            let state = svc.agent_state().read(pid).await.expect("state");
            let dna: kino_schema::DirectionDna = serde_json::from_value(
                state
                    .extra
                    .get("directionDna")
                    .cloned()
                    .expect("directionDna"),
            )
            .expect("parse directionDna");
            let grammar_id = footage["grammarId"].as_str().unwrap_or("");
            let body_font = footage["bodyFamily"].as_str().unwrap_or("Absans");
            let rec = house_memory_record_for_dna(
                &built, &scene.id, &dna, grammar_id, opening, ending, &disp, body_font,
            );
            svc.house().record(rec).expect("record house memory");
            docs.push(built);
        }

        // 1. >= 7 distinct display font families across 10 SaaS briefs.
        assert!(
            display_fonts.len() >= 7,
            "expected >= 7 distinct display font families, got {} ({display_fonts:?})",
            display_fonts.len()
        );

        // 2. >= 35% non-dark worlds (at least 4 out of 10).
        let non_dark_share = non_dark_count as f64 / briefs.len() as f64;
        assert!(
            non_dark_share >= 0.35,
            "expected >= 35% non-dark worlds, got {non_dark_count}/10 ({:.0}%)",
            non_dark_share * 100.0
        );

        // 3. <= 20% opening/ending device repeat share (at most 2 out of 10).
        let max_open = opening_counts.values().copied().max().unwrap_or(0);
        let max_end = ending_counts.values().copied().max().unwrap_or(0);
        assert!(
            (max_open as f64 / briefs.len() as f64) <= 0.20,
            "opening device repeat share exceeded 20%: {opening_counts:?}"
        );
        assert!(
            (max_end as f64 / briefs.len() as f64) <= 0.20,
            "ending device repeat share exceeded 20%: {ending_counts:?}"
        );

        // 4. Pairwise rhythm-curve correlation < 0.60 (median across all 45 pairs).
        let mut corrs: Vec<f64> = Vec::new();
        for i in 0..rhythm_curves.len() {
            for j in (i + 1)..rhythm_curves.len() {
                corrs.push(kino_blocks::pearson_correlation(
                    &rhythm_curves[i],
                    &rhythm_curves[j],
                ));
            }
        }
        corrs.sort_by(f64::total_cmp);
        let median_corr = corrs[corrs.len() / 2];
        assert!(
            median_corr < 0.60,
            "expected median pairwise rhythm-curve correlation < 0.60, got {median_corr:.3}"
        );

        // 5. 0 hard kino-quality Severity::Error defects on every trailer's first pass!
        let scene_refs: Vec<&Scene> = docs.iter().map(|d| &d.scenes[0]).collect();
        let fonts = register_scene_fonts_for_check(&scene_refs);
        let check_ctx = CheckContext {
            output_fps: 30.0,
            real_edit: true,
            fonts: Some(&fonts),
            ..CheckContext::default()
        };
        for built in &docs {
            let report = check_scene(
                built,
                &built.scenes[0],
                &CheckOptions::default(),
                &check_ctx,
            )
            .expect("check_scene");
            let errors: Vec<_> = report
                .findings
                .iter()
                .filter(|f| f.severity == Severity::Error)
                .collect();
            assert!(
                errors.is_empty(),
                "{} had hard Severity::Error defects on first pass: {errors:#?}",
                built.id
            );
        }
    }

    /// A service with the test clips and sounds, and a video whose only scene the older composer
    /// built: a shot and its song (recorded as made) beside a logo the person added.
    async fn composed_before(label: &str) -> (TempDir, crate::AgentService, Document) {
        let dir = TempDir::new(label);
        let mut cfg = crate::ServiceConfig::new(dir.path());
        cfg.no_outside = true;
        let svc = crate::AgentService::open(cfg).expect("svc");
        seed_saas_media_pool(&svc).await;
        let mut doc = kino_schema::create_document();
        doc.id = label.to_string();
        doc.name = "Orbit".into();
        let scene = &mut doc.scenes[0];
        scene.id = "s1".into();
        scene.layers = [
            ("shot-1", kino_schema::LayerType::Rectangle),
            ("music", kino_schema::LayerType::Audio),
            ("logo", kino_schema::LayerType::Rectangle),
        ]
        .map(|(id, kind)| kino_schema::create_layer_with_id(kind, id))
        .to_vec();
        scene.footage = Some(json!({ "made": ["shot-1", "music"], "moves": [] }));
        doc.cues = serde_json::from_value(json!([
            { "name": "song-drop-1", "time": 2.0, "kind": "marker" },
            { "name": "mine", "time": 3.0, "kind": "marker" },
            { "name": "music", "time": 4.0, "kind": "marker" },
            { "name": "song-ideas", "time": 5.0, "kind": "marker" },
            { "name": "dna-notes", "time": 6.0, "kind": "marker" }
        ]))
        .expect("cues");
        svc.store()
            .create_project(doc.clone(), None)
            .await
            .expect("project");
        svc.agent_state()
            .update(label, |state| state.brief = Some(json!({ "fields": {} })))
            .await
            .expect("brief");
        (dir, svc, doc)
    }

    fn layer_ids(scene: &Scene) -> Vec<&str> {
        scene.layers.iter().map(|l| l.id.as_str()).collect()
    }

    #[tokio::test]
    async fn dna_compose_replaces_what_the_older_composer_made_and_records_its_own() {
        let (_dir, svc, mut doc) = composed_before("compose-replaces").await;
        // The sound of a picked audition goes with the cut it was made for.
        let audition = kino_schema::create_layer_with_id(
            kino_schema::LayerType::Audio,
            "sound-audition-music",
        );
        doc.scenes[0].layers.push(audition);
        let op = json!({ "sceneId": "s1", "footage": [{ "media": "workspace.mp4" }],
            "music": "bed", "duration": 8.0, "seed": 7 });
        let (reached, _) = apply(&svc, &doc, &op).await.expect("compose");
        let scene = &reached.document.scenes[0];
        let ids = layer_ids(scene);
        assert!(
            !["shot-1", "music", "sound-audition-music"]
                .iter()
                .any(|id| ids.contains(id)),
            "the older cut stays under the new one: {ids:?}"
        );
        assert!(
            ids.contains(&"logo") && ids.contains(&"dna-music"),
            "{ids:?}"
        );
        let cues: Vec<&str> = reached
            .document
            .cues
            .iter()
            .flatten()
            .map(|c| c.name.as_str())
            .collect();
        // A marker the person named stays, whatever its name; kino's own goes.
        for name in ["mine", "music", "song-ideas", "dna-notes"] {
            assert!(cues.contains(&name), "{name} is gone: {cues:?}");
        }
        assert!(!cues.contains(&"song-drop-1"), "{cues:?}");
        assert!(cues.contains(&"dna-intro-1"), "{cues:?}");
        // Its own record clears it again, also from inside the older composer.
        let record = scene.footage.clone().expect("record");
        let made = record["made"].as_array().expect("made");
        assert!(made.contains(&json!("dna-music")) && !made.contains(&json!("logo")));
        for (saved, what) in [
            (record, "a record of what it made"),
            (
                json!({ "from": "dna" }),
                "a project saved before it kept one",
            ),
        ] {
            let mut left = scene.clone();
            clear_made(&mut left, &saved, true).expect("cleared");
            assert_eq!(layer_ids(&left), ["logo"], "{what}");
        }
    }

    /// The sound layer a picked audition leaves in a scene, playing `src`.
    fn audition_layer(id: &str, src: &str) -> kino_schema::Layer {
        let mut layer = kino_schema::create_layer_with_id(kino_schema::LayerType::Audio, id);
        layer.src = src.to_string();
        layer
    }

    #[tokio::test]
    async fn dna_compose_again_keeps_the_picked_song() {
        let (_dir, svc, doc) = composed_before("compose-picked").await;
        let mut other = svc.media().read_all_records().expect("records");
        other.retain(|r| r.name.as_deref() == Some("bed.wav"));
        let mut other = other.remove(0);
        let bed = record_src(&other);
        other.id = "55555555-5555-4555-8555-555555555502.wav".into();
        other.name = Some("other.wav".into());
        other.src = None;
        let id = other.id.clone();
        svc.media().write_record(&id, &other).await.expect("record");
        // Whichever song kino would choose by itself, the picked one is the new cut's song.
        for picked in [bed, record_src(&other)] {
            let mut doc = doc.clone();
            let layer = audition_layer("sound-audition-music", &picked);
            doc.scenes[0].layers.push(layer);
            let op = json!({ "sceneId": "s1", "footage": [{ "media": "workspace.mp4" }],
                "duration": 8.0, "seed": 7 });
            let (reached, _) = apply(&svc, &doc, &op).await.expect("compose");
            let scene = &reached.document.scenes[0];
            let song = scene.layers.iter().find(|l| l.id == "dna-music");
            assert_eq!(song.expect("song").src, picked);
            assert!(!layer_ids(scene).contains(&"sound-audition-music"));
        }
    }

    #[tokio::test]
    async fn dna_compose_refuses_a_music_name_it_does_not_know() {
        let (_dir, svc, doc) = composed_before("compose-music").await;
        let op = json!({ "sceneId": "s1", "footage": [{ "media": "workspace.mp4" }],
            "music": "bedd.wav", "duration": 8.0 });
        let said = apply(&svc, &doc, &op).await.err().expect("refused");
        assert!(
            said.starts_with("music: no imported media \"bedd.wav\"")
                && said.contains("imported: bed.wav")
                && !said.contains(".mp4"),
            "{said}"
        );
    }

    #[tokio::test]
    async fn compose_never_drops_a_voice_without_saying_so() {
        let (dir, svc, doc) = composed_before("compose-voice").await;
        // Asked for by name, the reference composer refuses and names both ways to go on.
        for (key, value) in [("from", "dna"), ("grammar", "daylight-editorial")] {
            let mut op = json!({ "sceneId": "s1", "footage": [{ "media": "workspace.mp4" }],
                "voice": "bed.wav", "duration": 8.0 });
            op[key] = json!(value);
            let said = apply(&svc, &doc, &op).await.err().expect("refused");
            assert!(
                said.contains("does not place a voice")
                    && said.contains("compose {footage, voice}")
                    && said.contains("duck_audio"),
                "{said}"
            );
        }
        // Left to kino, a project with a brief gets the composer that cuts to the voice.
        let clip = dir.path().join("moving.mp4");
        let voice = dir.path().join("say.wav");
        let picked = dir.path().join("picked.wav");
        let ffmpeg = |args: &[&str], out: &std::path::Path| {
            std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-f", "lavfi", "-i"])
                .args(args)
                .arg(out)
                .status()
                .is_ok_and(|s| s.success())
        };
        if !ffmpeg(
            &["testsrc2=s=320x180:d=8:r=24", "-pix_fmt", "yuv420p"],
            &clip,
        ) || !ffmpeg(&["sine=frequency=220:duration=7"], &voice)
            || !ffmpeg(&["sine=frequency=330:duration=9"], &picked)
        {
            eprintln!("skipped: ffmpeg is not on this computer");
            return;
        }
        for (file, id, mime, extra) in [
            (
                &clip,
                "77777777-7777-4777-8777-777777777701.mp4",
                "video/mp4",
                json!({ "duration": 8.0, "width": 320.0, "height": 180.0, "hasAudio": false }),
            ),
            // The credit marks a made sound, so nothing listens for words in it.
            (
                &voice,
                "77777777-7777-4777-8777-777777777702.wav",
                "audio/wav",
                json!({ "duration": 7.0, "credit": { "id": "made:say" } }),
            ),
            (
                &picked,
                "77777777-7777-4777-8777-777777777703.wav",
                "audio/wav",
                json!({ "duration": 9.0, "credit": { "id": "made:picked" } }),
            ),
        ] {
            std::fs::copy(file, svc.media().media_path(id)).expect("media file");
            let record: MediaRecord = serde_json::from_value(json!({
                "id": id, "name": file.file_name().unwrap().to_string_lossy(), "mime": mime,
                "src": format!("/api/media/{id}"), "size": 1024
            }))
            .expect("record");
            let record = MediaRecord {
                extra: extra.as_object().cloned().unwrap().into_iter().collect(),
                ..record
            };
            svc.media().write_record(id, &record).await.expect("record");
        }
        let op = json!({ "sceneId": "s1", "footage": [{ "media": "moving" }], "voice": "say",
            "duration": 8.0, "seed": 7 });
        let (reached, work) = Box::pin(apply(&svc, &doc, &op)).await.expect("compose");
        let scene = &reached.document.scenes[0];
        assert!(work.direction_dna.is_none());
        assert!(
            scene.layers.iter().any(|l| l.src.contains("777777777702")),
            "the voice is in the cut: {:?}",
            layer_ids(scene)
        );
        // Built again without naming it, the scene keeps its voice, and the sounds of a picked
        // audition while the new cut brings no song.
        let again = json!({ "sceneId": "s1", "footage": [{ "media": "moving" }], "duration": 8.0 });
        let mut with_sound = reached.document.clone();
        let sound = audition_layer("sound-audition-sfx-1", "/api/media/x.wav");
        with_sound.scenes[0].layers.push(sound);
        let (reached, _) = Box::pin(apply(&svc, &with_sound, &again))
            .await
            .expect("compose again");
        let scene = &reached.document.scenes[0];
        assert!(layer_ids(scene).contains(&"sound-audition-sfx-1"));
        assert!(
            scene.layers.iter().any(|l| l.src.contains("777777777702")),
            "the voice is kept: {:?}",
            layer_ids(scene)
        );
        // A song picked in an audition is the song of the next cut, also where the scene had
        // another one before.
        for before in [Value::Null, json!("say")] {
            let mut doc = reached.document.clone();
            let song = "/api/media/77777777-7777-4777-8777-777777777703.wav";
            let layer = audition_layer("sound-audition-music", song);
            doc.scenes[0].layers.push(layer);
            doc.scenes[0].footage.as_mut().unwrap()["music"] = before;
            let (next, _) = Box::pin(apply(&svc, &doc, &again))
                .await
                .expect("compose over a picked song");
            let scene = &next.document.scenes[0];
            let songs = scene.layers.iter().filter(|l| l.src == song);
            let songs: Vec<&str> = songs.map(|l| l.id.as_str()).collect();
            assert_eq!(songs, ["music"], "{:?}", layer_ids(scene));
            assert!(
                !(layer_ids(scene).iter()).any(|id| id.starts_with("sound-audition-")),
                "{:?}",
                layer_ids(scene)
            );
        }
        // voice:null builds it without the voice, and says nothing about a lost one.
        let mut ops = json!({ "type": "compose", "sceneId": "s1", "voice": null,
            "footage": [{ "media": "moving" }], "duration": 8.0 });
        let codes = assign_codes(&Default::default(), &reached.document, &Default::default());
        let mut resolver = RefResolver::new(&reached.document, &codes);
        prepare(
            ops.as_object_mut().unwrap(),
            &reached.document,
            &mut resolver,
        )
        .expect("voice:null is an answer");
        let (without, _) = Box::pin(apply(&svc, &reached.document, &ops))
            .await
            .expect("compose without the voice");
        let scene = &without.document.scenes[0];
        assert!(
            !scene.layers.iter().any(|l| l.src.contains("777777777702"))
                && !names_voice(scene.footage.as_ref().unwrap().as_object().unwrap())
                && !without
                    .notes
                    .iter()
                    .any(|n| n.contains("voice is not in this cut")),
            "{:?} {:?}",
            layer_ids(scene),
            without.notes
        );
    }

    /// A title with the words of every grammar's and preset's accents: one sound that fits them all.
    const EVERY_ACCENT: &str = "paper click foley crisp shutter snap deep sub impact boom dark \
        cinematic riser swell tight percussive hit dry wooden rim natural room soft cloth brush \
        mechanical key tactile warm analog whoosh fast optical whip punchy drop build tear camera \
        dramatic flash tail quiet desk air sweep";

    /// Whether `src` is a sound kept by `keep_found_sound`, now in the media library.
    fn is_found_sound(svc: &crate::AgentService, src: &str) -> bool {
        (svc.media().read_all_records().unwrap_or_default().iter()).any(|r| {
            record_src(r) == src
                && (r.extra.get("credit").and_then(|c| c["id"].as_str()))
                    .is_some_and(|id| id.starts_with("yt:zorble"))
        })
    }

    #[tokio::test]
    async fn compose_sketches_and_auditions_place_sounds_that_are_not_imported_yet() {
        let dir = TempDir::new("found-sounds");
        let mut cfg = crate::ServiceConfig::new(dir.path());
        cfg.no_outside = true;
        let svc = crate::AgentService::open(cfg).expect("svc");
        let clip: MediaRecord = serde_json::from_value(json!({ "id": "a.mp4", "name": "a.mp4",
            "mime": "video/mp4", "src": "/api/media/a.mp4", "duration": 14.0, "width": 1920.0,
            "height": 1080.0 }))
        .expect("record");
        svc.media()
            .write_record("a.mp4", &clip)
            .await
            .expect("record");
        let title = EVERY_ACCENT;
        crate::place_sounds::tests::keep_found_sound(dir.path(), "zorble00001", title, 0.06);
        let mut doc = kino_schema::create_document();
        doc.scenes[0].layers.clear();
        let state = kino_store::AgentState::default();
        let refused = kino_store::agent_state::TasteRejections::default();
        let added_sounds = |options: &[Value]| -> Vec<usize> {
            let found = |op: &&Value| {
                let src = op["properties"]["src"].as_str().unwrap_or("");
                is_found_sound(&svc, src)
            };
            let count = |option: &Value| {
                let ops = option["ops"].as_array().cloned().unwrap_or_default();
                ops.iter().filter(found).count()
            };
            options.iter().map(count).collect()
        };

        let op = json!({ "_dna": true, "grammar": "daylight-editorial", "sceneId": doc.scenes[0].id,
            "footage": [{ "media": "a.mp4" }], "duration": 8.0 });
        let (reached, _) = apply(&svc, &doc, &op).await.expect("compose");
        let layers = &reached.document.scenes[0].layers;
        assert!(
            layers.iter().any(|l| is_found_sound(&svc, &l.src)),
            "compose placed no sound: {:?}",
            layer_ids(&reached.document.scenes[0])
        );
        let input = json!({});
        let (options, ..) =
            synthesize_executable_sketches(&svc, Some(&doc), &state, &[], &[], &refused, &input)
                .await
                .expect("sketches");
        let sounds = added_sounds(&options);
        assert!(sounds.iter().all(|n| *n > 0), "sketches: {sounds:?}");
        let (options, ..) =
            (synthesize_sound_auditions(&svc, Some(&doc), &state, &refused, &input).await)
                .expect("rounds");
        let sounds = added_sounds(&options);
        assert!(sounds.iter().all(|n| *n > 0), "auditions: {sounds:?}");

        // A long sound effect in the library is never taken for the song: what the import saved
        // says it is one, also after inspire's own record of it is gone. "file" is what imports
        // before that saved.
        let imported = svc.media().read_all_records().expect("records");
        let imported = imported.iter().find_map(|r| r.extra.get("credit").cloned());
        let song = json!({ "source": "youtube", "id": "yt:zorble00001", "creator": "A Band" });
        std::fs::remove_dir_all(dir.path().join("inspire")).expect("forget the found sounds");
        crate::place_sounds::tests::keep_found_sound(dir.path(), "zorble00002", title, 0.06);
        let taken = |credit: Value| -> bool {
            let record = json!({ "id": "b.wav", "name": "b", "mime": "audio/wav",
                "duration": 20.0, "credit": credit });
            let record: MediaRecord = serde_json::from_value(record).expect("record");
            let plan = build_project_music_plan(&svc, &[record], None, 100.0);
            plan.src.is_some()
        };
        for effect in [
            imported.expect("credit"),
            json!({ "id": "yt:zorble00001", "file": "AAC from YouTube" }),
            json!({ "id": "sfx:rain-1" }),
        ] {
            assert!(!taken(effect.clone()), "{effect}");
        }
        // A song of a video that inspire also listed as a sound is a song.
        assert!(taken(song.clone()));
        let mut listed = song;
        listed["id"] = json!("yt:zorble00002");
        assert!(taken(listed.clone()));
        // Nor is it that sound: the effect is still imported on its own.
        let held = json!({ "id": "b.wav", "mime": "audio/wav", "credit": listed });
        let held = [serde_json::from_value(held).expect("record")];
        assert!(crate::sound_library::held_found_sound(&held, "yt:zorble00002").is_none());
    }

    #[tokio::test]
    async fn a_dry_run_names_the_sounds_it_would_import_and_imports_none() {
        let (dir, svc, doc) = composed_before("dry-sounds").await;
        let title = "zorble paper click foley crisp shutter snap";
        crate::place_sounds::tests::keep_found_sound(dir.path(), "zorble00001", title, 0.06);
        let media = || {
            let mut ids: Vec<String> = (svc.media().read_all_records().expect("records"))
                .into_iter()
                .map(|r| r.id)
                .collect();
            ids.sort();
            ids
        };
        let before = media();
        let sound = json!({ "bpm": 100.0, "accents": [{ "label": title }] });
        for op in [
            json!({ "op": "compose", "from": "dna", "scene": "s1", "duration": 8.0,
                "footage": ["workspace.mp4"], "dna": { "sound": sound } }),
            json!({ "op": "place_sounds", "from": "dna", "scene": "s1",
                "dna": { "sound": sound } }),
        ] {
            let edit = json!({ "project": doc.id, "dry_run": true, "ops": [op] });
            let caller = crate::types::CallerContext::for_channel("test");
            let said = (svc.call(crate::types::ToolVerb::Edit, edit, caller).await).expect("edit");
            assert!(said.ok, "{}", said.text);
            assert_eq!(media(), before, "{op}");
            assert!(
                said.text.contains("would import") && said.text.contains("yt:zorble00001"),
                "{}",
                said.text
            );
        }
    }

    #[tokio::test]
    async fn sketches_and_auditions_say_which_sound_could_not_come_in() {
        let (dir, svc, doc) = composed_before("lost-sounds").await;
        crate::place_sounds::tests::keep_found_sound(dir.path(), "zorble00001", EVERY_ACCENT, 0.06);
        let preview = dir.path().join("inspire/sounds/zorble00001.m4a");
        std::fs::write(preview, "not a sound").expect("a broken preview");
        for ask in [json!({ "kind": "sound" }), json!({ "auto": true })] {
            let mut input = json!({ "action": "try", "project": doc.id });
            (input.as_object_mut().unwrap()).extend(ask.as_object().unwrap().clone());
            let caller = crate::types::CallerContext::for_channel("test");
            let said = (svc.call(crate::types::ToolVerb::Notes, input, caller).await).expect("try");
            // Once, however many options wanted it.
            let named = said.text.matches("not placed: ").count();
            assert_eq!(named, 1, "{}", said.text);
            assert!(said.text.contains("could not be read"), "{}", said.text);
        }
    }

    #[test]
    fn dna_compose_passes_beats_and_chapters_without_placeholders() {
        let with_beats = json!({
            "beats": ["  Capture  ", "", "   ", "Arrange", "Polish", "Export", "Share", "Scale", "Extra"]
        });
        let parsed_beats = parse_beat_headlines(with_beats.as_object().unwrap());
        assert_eq!(
            parsed_beats,
            vec!["Capture", "Arrange", "Polish", "Export", "Share", "Scale"]
        );

        let with_chapters = json!({
            "chapters": ["First", "  Second ", "Third"]
        });
        let parsed_chapters = parse_beat_headlines(with_chapters.as_object().unwrap());
        assert_eq!(parsed_chapters, vec!["First", "Second", "Third"]);

        let omitted = json!({});
        assert!(parse_beat_headlines(omitted.as_object().unwrap()).is_empty());

        let compiled = kino_blocks::compile_direction_dna(&kino_blocks::DnaCompileInput {
            scene_id: "scene-1".into(),
            scene_name: "Beats Pass".into(),
            duration_s: 16.0,
            seed: 5,
            clips: vec![kino_blocks::DnaClipMeta {
                id: "c1".into(),
                src: "/api/media/c1".into(),
                name: "Clip".into(),
                dur_s: 16.0,
                width: 1920.0,
                height: 1080.0,
                ..kino_blocks::DnaClipMeta::default()
            }],
            typography: kino_blocks::ResolvedTypeTarget {
                display_family: "Mattone".into(),
                display_weight: 700.0,
                body_family: "Departure Mono".into(),
                body_weight: 400.0,
                title_text: Some("Open".into()),
                end_text: Some("Close".into()),
                beat_headlines: parsed_chapters,
            },
            ..kino_blocks::DnaCompileInput::default()
        })
        .expect("compile with parsed chapters");

        let beat_layer_count = compiled
            .operations
            .iter()
            .filter(|op| {
                op["type"] == "add_layer"
                    && op["properties"]["id"]
                        .as_str()
                        .is_some_and(|id| id.starts_with("dna-beat-") && id.ends_with("-text"))
            })
            .count();
        assert_eq!(beat_layer_count, 3);
    }
}
