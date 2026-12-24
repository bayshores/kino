//! Timeline ops: named cues (`set_cue`, `remove_cue`), a scene's length (`retime`), a ripple
//! insert (`shift`) and scene templates (`make_template`, `use_template`).

use std::cell::{Cell, OnceCell};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use kino_anim::{has_media_play, retime_behavior};
use kino_audio_plan::music::{SongEventGrid, snap_text, song_event_grid};
use kino_audio_plan::song_shape::{BARS_SINCE, SONG_SHAPE_VERSION};
use kino_audio_plan::{
    AudioPlanError, footage_cue_time, move_beat_cues, move_cuts_to_events, shift_scene,
};
use kino_blocks::scene::values::round;
use kino_ops::{OperationContext, apply_operations};
use kino_schema::{
    BehaviorSpec, Cue, Document, Layer, LayerRole, LayerType, MAX_TIME, Scene, SceneRest,
    SceneTemplate, TemplateField,
};
use kino_store::{is_valid_media_id, parse_media_source};
use kino_text::FontRegistry;
use serde_json::{Map, Value, json};

use crate::AgentService;
use crate::reach_ops::Reached;
use crate::refs::{RefKind, RefResolver, assign_codes, closest, is_uuid_like};
use crate::scene_ops::{SceneBuilder, id_base, label, picked_families, slug};
use crate::stage_media::StageMedia;
use crate::times::{TimeLookup, ids_in_document, resolve_at};

use crate::loudness::SONG_CONFIDENCE;

/// Returns `library {topic:"op", name}` help text for timeline ops.
pub fn help(op_type: &str) -> Option<&'static str> {
    Some(match op_type {
        "set_cue" => {
            "set_cue {name, at | layer, media}: a named moment (a marker) that at:\"cue:<name>\" points at. at is seconds or any other at form. Or layer + media: pinned to media seconds into a video or audio clip's file; it follows the clip when trimmed, moved or sped up (not a Speed animation)."
        }
        "remove_cue" => "remove_cue {name}: removes a marker you set.",
        "make_template" => {
            "make_template {scene, intro?, outro?, fields?: [{name, layer, property}]}: the first intro and last outro seconds keep their timing when the scene is retimed; fields are what use_template may change (default: every text and picture)."
        }
        "use_template" => {
            "use_template {template, id?, name?, values?: {field: value}, duration?}: a new scene copied from a template scene, with its fields set and, with duration, retimed."
        }
        "retime" => {
            "retime {scene, duration}: changes a scene's length. A template keeps its intro and outro timing and stretches the middle; a composed scene is composed again; any other scene keeps its first and last 15%. retime {scene, snap:\"song\", from, to, reach?}: each picture cut from from to to (seconds) moves to the nearest strong song onset within reach (default half the median shot there), else the nearest beat; every layer keeps its file time, and a cut that would cut a kept line or run a clip past its file stays and is named (topic mix)."
        }
        "shift" => {
            "shift {at, by, scene?}: a ripple insert. Everything at or after at (layer play times, animations, cues, captions, rests) moves by seconds and the scene grows by by; an animation running across at stretches. A negative by takes out the by seconds before at, refused when something starts or ends in them. at takes any at form (\"cue:win\")."
        }
        _ => return None,
    })
}

fn text<'a>(obj: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    obj.get(key).and_then(Value::as_str)
}

fn finite(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|n| n.is_finite())
}

/// 1 to `most` letters or digits, the first a letter or digit, the rest also any of `more`.
fn good_name(name: &str, most: usize, more: &[char]) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && name.chars().count() <= most
        && chars.all(|c| c.is_ascii_alphanumeric() || more.contains(&c))
}

/// The scene the op names, or the only scene.
fn scene_ref(
    obj: &Map<String, Value>,
    resolver: &RefResolver,
    what: &str,
    default_scene: &str,
) -> Result<String, String> {
    if let Some(raw) = obj.get("sceneId") {
        let raw = raw.as_str().ok_or("scene is a scene's name or code.")?;
        return resolver.resolve(raw, RefKind::Scene).map_err(|e| e.message);
    }
    match resolver.scenes()[..] {
        [] => Ok(default_scene.to_string()),
        [(only, _)] => Ok(only.to_string()),
        ref scenes => {
            let ids: Vec<&str> = scenes.iter().map(|(id, _)| *id).take(3).collect();
            Err(format!(
                "{what} needs scene when the project has more than one scene. Scenes: {}.",
                ids.join(", ")
            ))
        }
    }
}

fn check_duration(obj: &Map<String, Value>) -> Result<(), String> {
    match obj.get("duration") {
        None => Ok(()),
        Some(value) if finite(Some(value)).is_some_and(|d| (1.0..=600.0).contains(&d)) => Ok(()),
        Some(_) => Err("duration is seconds from 1 to 600.".into()),
    }
}

/// A plain count of seconds: a number, or text such as "2.5" (no sign, no unit).
fn plain_seconds(value: &Value) -> Option<f64> {
    if let Some(number) = value.as_f64() {
        return Some(number);
    }
    let words = value.as_str()?.trim();
    let digits = words.chars().filter(char::is_ascii_digit).count();
    let dots = words.chars().filter(|c| *c == '.').count();
    let plain = digits > 0 && dots <= 1 && digits + dots == words.len() && !words.ends_with('.');
    plain.then(|| words.parse().ok()).flatten()
}

/// "after:Title+0.2" with the layer or animation name turned into its ID, so the time resolves
/// against the document as it is when the op runs.
pub(crate) fn at_with_ids(value: &Value, resolver: &RefResolver) -> Value {
    let Some((how, name)) = value.as_str().and_then(|w| w.trim().split_once(':')) else {
        return value.clone();
    };
    if how != "after" && how != "with" {
        return value.clone();
    }
    let name = name.trim();
    let split = name.rfind(['+', '-']).filter(|at| *at > 0).filter(|at| {
        let number = name[at + 1..].trim().trim_end_matches('s');
        number.parse::<f64>().is_ok_and(f64::is_finite)
    });
    let tries = std::iter::once((name, "")).chain(split.map(|at| (name[..at].trim(), &name[at..])));
    for (whole, offset) in tries {
        for kind in [RefKind::Animation, RefKind::Layer] {
            if let Ok(id) = resolver.resolve(whole, kind) {
                return json!(format!("{how}:{id}{offset}"));
            }
        }
    }
    value.clone()
}

/// Checks the op and resolves its refs. Runs in translate, so
/// a scene use_template makes can be named by later ops of the same edit.
pub fn prepare(
    obj: &mut Map<String, Value>,
    resolver: &mut RefResolver,
    default_scene: &str,
) -> Result<(), String> {
    let op_type = text(obj, "type").unwrap_or_default().to_string();
    match op_type.as_str() {
        "set_cue" => {
            let name = text(obj, "name").unwrap_or_default();
            if !good_name(name, 64, &['.', '_', '-']) {
                return Err("name is 1 to 64 letters, digits, dots, dashes or underscores.".into());
            }
            if obj.contains_key("layerId") || obj.contains_key("media") {
                if obj.contains_key("at") || obj.contains_key("time") {
                    return Err("Give at (a scene time) or layer + media (a moment of a clip's file), not both.".into());
                }
                let Some(raw) = text(obj, "layerId") else {
                    return Err(
                        "media needs layer: the video or audio layer whose file it counts in."
                            .into(),
                    );
                };
                if !finite(obj.get("media")).is_some_and(|media| media >= 0.0) {
                    return Err("media is seconds into the clip's own file, 0 or more.".into());
                }
                let id = resolver
                    .resolve(raw, RefKind::Layer)
                    .map_err(|e| e.message)?;
                obj.insert("layerId".into(), json!(id));
                return Ok(());
            }
            if !obj.contains_key("at")
                && let Some(time) = obj.remove("time")
            {
                obj.insert("at".into(), time);
            }
            let at = obj.get("at").ok_or(
                "set_cue needs at: seconds, or a time such as \"after:title.in\".".to_string(),
            )?;
            let at = at_with_ids(at, resolver);
            obj.insert("at".into(), at);
        }
        "remove_cue" => {
            if text(obj, "name").is_none_or(str::is_empty) {
                return Err("remove_cue needs name.".into());
            }
        }
        "make_template" => {
            let scene = scene_ref(obj, resolver, "make_template", default_scene)?;
            obj.insert("sceneId".into(), json!(scene));
            for key in ["intro", "outro"] {
                if obj.contains_key(key) && !finite(obj.get(key)).is_some_and(|n| n >= 0.0) {
                    return Err(format!("{key} is seconds, 0 or more."));
                }
            }
            if let Some(fields) = obj.get("fields") {
                let Some(list) = fields.as_array().filter(|list| list.len() <= 12) else {
                    return Err("fields is a list of at most 12 {name, layer, property}.".into());
                };
                let mut resolved = Vec::new();
                for field in list {
                    let Some((record, layer)) = field
                        .as_object()
                        .and_then(|record| Some((record, record.get("layer")?.as_str()?)))
                    else {
                        return Err("Each field is {name, layer, property}.".into());
                    };
                    let id = resolver
                        .resolve(layer, RefKind::Layer)
                        .map_err(|e| e.message)?;
                    let mut record = record.clone();
                    record.insert("layer".into(), json!(id));
                    resolved.push(Value::Object(record));
                }
                obj.insert("fields".into(), json!(resolved));
            }
        }
        "use_template" => {
            let source = obj
                .get("template")
                .or(obj.get("sceneId"))
                .and_then(Value::as_str)
                .ok_or("use_template needs template, the template scene.")?;
            let source = resolver
                .resolve(source, RefKind::Scene)
                .map_err(|e| e.message)?;
            obj.remove("sceneId");
            let source_name = resolver
                .scenes()
                .into_iter()
                .find(|(id, _)| *id == source)
                .map_or_else(String::new, |(_, name)| name.to_string());
            let base = if is_uuid_like(&source) {
                Some(slug(&source_name)).filter(|s| !s.is_empty())
            } else {
                Some(source.clone())
            }
            .unwrap_or_else(|| "scene".into());
            let id = match obj.remove("id") {
                Some(id) => match id.as_str() {
                    Some(id)
                        if good_name(id, 48, &['_', '-'])
                            && !resolver.exists(RefKind::Scene, id) =>
                    {
                        id.to_string()
                    }
                    _ => {
                        return Err("id must be a new scene ID: 1 to 48 letters, digits, dashes or underscores.".into());
                    }
                },
                None => (2..500)
                    .map(|n| format!("{base}-t{n}"))
                    .find(|id| !resolver.exists(RefKind::Scene, id))
                    .ok_or_else(|| format!("No free ID for {base}."))?,
            };
            if obj.get("values").is_some_and(|v| !v.is_object()) {
                return Err("values is {field: value}.".into());
            }
            check_duration(obj)?;
            let name = text(obj, "name")
                .map(str::to_string)
                .unwrap_or_else(|| new_scene_name(&source_name));
            resolver.declare_scene(id.clone(), name);
            obj.insert("template".into(), json!(source));
            obj.insert("newSceneId".into(), json!(id));
        }
        "retime" => {
            let scene = scene_ref(obj, resolver, "retime", default_scene)?;
            obj.insert("sceneId".into(), json!(scene));
            if let Some(snap) = obj.get("snap") {
                if snap != "song" {
                    return Err("snap is \"song\": retime {snap:\"song\", from, to} moves the picture cuts there onto the song's strong onsets.".into());
                }
                for key in ["from", "to"] {
                    if obj.get(key).and_then(Value::as_f64).is_none() {
                        return Err(format!(
                            "retime {{snap:\"song\"}} needs {key}: scene seconds of the span whose cuts move."
                        ));
                    }
                }
                if finite(obj.get("to")) <= finite(obj.get("from")) {
                    return Err("to is after from.".into());
                }
                if let Some(reach) = obj.get("reach")
                    && !reach.as_f64().is_some_and(|r| r > 0.0 && r <= 2.0)
                {
                    return Err("reach is seconds, over 0 and at most 2.".into());
                }
                return Ok(());
            }
            if !obj.contains_key("duration") {
                return Err("retime needs duration, the new length in seconds.".into());
            }
            check_duration(obj)?;
        }
        "shift" => {
            let scene = scene_ref(obj, resolver, "shift", default_scene)?;
            obj.insert("sceneId".into(), json!(scene));
            let at = obj.get("at").ok_or(
                "shift needs at: the time from which everything moves (seconds or \"cue:<name>\")."
                    .to_string(),
            )?;
            let at = at_with_ids(at, resolver);
            obj.insert("at".into(), at);
            if !finite(obj.get("by")).is_some_and(|by| by != 0.0) {
                return Err("shift needs by: seconds to insert (positive) or take out before at (negative).".into());
            }
        }
        _ => {}
    }
    Ok(())
}

fn new_scene_name(source_name: &str) -> String {
    format!("{source_name} copy").chars().take(120).collect()
}

fn plan_error(error: AudioPlanError) -> String {
    match error {
        AudioPlanError::Plan(message) => message,
        other => other.to_string(),
    }
}

fn scene_index(doc: &Document, id: &str) -> Result<usize, String> {
    doc.scenes
        .iter()
        .position(|scene| scene.id == id)
        .ok_or_else(|| format!("No scene \"{id}\"."))
}

fn with_near(message: String, word: &str, names: &[String]) -> String {
    let near = closest(word, names, 3);
    if near.is_empty() {
        message
    } else {
        format!("{message} Did you mean {}?", near.join(", "))
    }
}

/// Applies one timeline op to `doc`.
pub async fn apply(
    svc: &AgentService,
    doc: &Document,
    op: &Value,
    fonts: Option<&FontRegistry>,
) -> Result<Reached, String> {
    let empty = Map::new();
    let obj = op.as_object().unwrap_or(&empty);
    let bundled;
    let fonts = match fonts {
        Some(fonts) => fonts,
        None => {
            bundled = FontRegistry::with_bundled();
            &bundled
        }
    };
    let mut doc = doc.clone();
    let mut notes = Vec::new();
    match text(obj, "type").unwrap_or_default() {
        "set_cue" => set_cue(&mut doc, obj, fonts, &mut notes)?,
        "remove_cue" => remove_cue(&mut doc, obj, &mut notes)?,
        "make_template" => make_template(&mut doc, obj, &mut notes)?,
        "use_template" => use_template(svc, &mut doc, obj, fonts, &mut notes)?,
        "retime" => {
            let index = scene_index(&doc, text(obj, "sceneId").unwrap_or_default())?;
            if obj.contains_key("snap") {
                snap_to_song(svc, &mut doc, index, obj, &mut notes);
                return Ok(Reached {
                    document: doc,
                    notes,
                });
            }
            let duration = finite(obj.get("duration")).ok_or("retime needs duration.")?;
            let scene = &doc.scenes[index];
            if scene.template.is_none() && scene.composition.is_some() {
                let id = scene.id.clone();
                return compose_again(svc, &doc, &id, duration).await;
            }
            retime_scene(&mut doc, index, duration, false, &mut notes)?;
        }
        "shift" => {
            let index = scene_index(&doc, text(obj, "sceneId").unwrap_or_default())?;
            let at = obj.get("at").cloned().unwrap_or(Value::Null);
            let at = match plain_seconds(&at) {
                Some(seconds) => seconds,
                None => {
                    let resolver = fresh_resolver(&doc);
                    resolve_at(&at, &lookup(&doc, &doc.scenes[index], fonts, &resolver))?
                }
            };
            let by = round(finite(obj.get("by")).unwrap_or(0.0));
            let label = label(&doc.scenes[index]);
            let id = doc.scenes[index].id.clone();
            let receipt = shift_scene(&mut doc, &id, round(at), by).map_err(plan_error)?;
            if let Some(bend) = &mut doc.scenes[index].time_bend {
                let mut before = 0.0;
                for knot in &mut bend.knots {
                    for second in knot[..2].iter_mut().filter(|s| **s >= at) {
                        *second = round((*second + by).max(0.0));
                    }
                    knot[0] = knot[0].max(before);
                    before = knot[0];
                }
            }
            let parts = [
                Some(receipt.shift),
                Some(receipt.scene),
                Some(receipt.moved),
            ];
            let parts: Vec<String> = parts
                .into_iter()
                .chain([receipt.beats, receipt.playing])
                .flatten()
                .collect();
            notes.push(format!("shift {label}: {}", parts.join("; ")));
        }
        other => return Err(format!("Unknown operation {other}.")),
    }
    Ok(Reached {
        document: doc,
        notes,
    })
}

/// retime {snap:"song", from, to, reach?}: each picture cut in the span moves onto the nearest
/// strong song onset (else beat) of the scene's song, read from its saved beat grid; the saved
/// board's cuts follow.
fn snap_to_song(
    svc: &AgentService,
    doc: &mut Document,
    index: usize,
    obj: &Map<String, Value>,
    notes: &mut Vec<String>,
) {
    let Some(grid) = song_grid_for(svc, doc, &doc.scenes[index]) else {
        notes.push(format!(
            "snap to song: no change (no song with saved beats in {}; detect_beats or fit_music measures one)",
            label(&doc.scenes[index])
        ));
        return;
    };
    let from = finite(obj.get("from")).unwrap_or(0.0);
    let to = finite(obj.get("to")).unwrap_or(0.0);
    let reach = finite(obj.get("reach"));
    let result = move_cuts_to_events(&mut doc.scenes[index], from, to, reach, &grid);
    notes.push(snap_text(&result));
    let moved: Vec<(f64, f64)> = result.moved.iter().map(|cut| (cut.from, cut.to)).collect();
    let id = doc.scenes[index].id.clone();
    crate::board_op::follow_board_cuts(doc, &id, &moved);
}

/// A media sidecar (`<file><suffix>`) parsed as JSON, or `None` when missing or unreadable.
pub(crate) fn sidecar(path: &Path, suffix: &str) -> Option<Value> {
    let text = fs::read_to_string(format!("{}{suffix}", path.display())).ok()?;
    serde_json::from_str(&text).ok()
}

/// The file's saved song shape (`.song`): it counts from version 5 (the sections are the same
/// since), but an older version's bars do not, as its first beat of the bar was found another way:
/// they are left out until the song is measured again. Cached by the sidecar's path, size, and modified time (the
/// newest `SHAPES_KEPT`, the least recently read out first), so a check, a look and an edit of one
/// song parse its shape once.
pub(crate) fn saved_song_shape(path: &Path) -> Option<Value> {
    let file = PathBuf::from(format!("{}.song", path.display()));
    let meta = fs::metadata(&file).ok()?;
    let key = (file, meta.len(), meta.modified().ok());
    if let Ok(mut kept) = SHAPES.lock()
        && let Some(index) = kept.iter().position(|(at, _)| *at == key)
    {
        let entry = kept.remove(index);
        let shape = entry.1.clone();
        kept.push(entry);
        return shape;
    }
    let current = u64::from(SONG_SHAPE_VERSION);
    let version = |shape: &Value| shape["version"].as_u64().unwrap_or(0);
    let mut shape = sidecar(path, ".song")
        .filter(|shape| (5..=current).contains(&version(shape)) && shape["sections"].is_array());
    if let Some(old) = shape
        .as_mut()
        .filter(|shape| version(shape) < u64::from(BARS_SINCE))
    {
        let sections = old["sections"].as_array_mut().into_iter().flatten();
        for item in sections.filter_map(Value::as_object_mut) {
            item.remove("bar");
        }
        if let Some(old) = old.as_object_mut() {
            old.retain(|key, _| !matches!(key.as_str(), "bars" | "chroma"));
        }
    }
    if let Ok(mut kept) = SHAPES.lock() {
        kept.retain(|(at, _)| at.0 != key.0);
        kept.push((key, shape.clone()));
        let over = kept.len().saturating_sub(SHAPES_KEPT);
        kept.drain(..over);
    }
    shape
}

/// Song shapes kept: one entry a song file.
const SHAPES_KEPT: usize = 32;
type ShapeKey = (PathBuf, u64, Option<std::time::SystemTime>);
static SHAPES: std::sync::Mutex<Vec<(ShapeKey, Option<Value>)>> = std::sync::Mutex::new(Vec::new());

/// A sound make_sound wrote is a song only when its steady beat lasts this long.
pub(crate) const MADE_SONG_SECONDS: f64 = 8.0;

/// The credit id in a file's media record, or "" without one.
fn credit_of(path: &Path) -> String {
    sidecar(path, ".json")
        .and_then(|record| record["credit"]["id"].as_str().map(str::to_string))
        .unwrap_or_default()
}

/// Whether a layer's saved song shape counts: what the layer says it is, else any file but a
/// library effect or a made sound, on any layer that plays its file (any long sound can have a
/// shape).
fn may_be_song(layer: &Layer, path: &Path) -> bool {
    kino_audio_plan::common::told_music(layer).unwrap_or_else(|| {
        let credit = credit_of(path);
        !kino_audio_plan::common::made_sound(layer)
            && !(credit.starts_with("sfx:") || credit.starts_with("made:"))
    })
}

/// Reads a file's saved `.beats` sidecar when the file is a song: not a
/// sound effect, and a steady beat (a tempo kino is sure of) or a found song (a music or YouTube
/// song search result measured as a song). The media record (`<file>.json`) is read once.
pub(crate) fn music_beats(path: &Path) -> Option<Value> {
    let credit = credit_of(path);
    if credit.starts_with("sfx:") {
        return None;
    }
    let beats = sidecar(path, ".beats")?;
    // A few steady taps (knitting needles, a clock) are not a song.
    if credit.starts_with("made:")
        && beats["duration"]
            .as_f64()
            .is_some_and(|d| d < MADE_SONG_SECONDS)
    {
        return None;
    }
    let bpm = beats["bpm"].as_f64().is_some_and(|b| b > 0.0);
    let steady = bpm && beats["confidence"].as_f64().unwrap_or(1.0) >= SONG_CONFIDENCE;
    let found = bpm
        && (credit.starts_with("music:") || credit.starts_with("yt:"))
        && Path::new(&format!("{}.song", path.display())).is_file();
    (steady || found).then_some(beats)
}

/// The song's beats saved by detect_beats and fit_music, as the scene plays them
/// for the scene's primary song (first audio layer with a saved
/// song shape (the board's music layer first), else its first audio layer that is a song. Each
/// sidecar is read once.
fn song_grid_for(svc: &AgentService, doc: &Document, scene: &Scene) -> Option<SongEventGrid> {
    let song = scene_song(svc, doc, scene)?;
    song_event_grid(scene, song.layer, song.beats.as_ref(), song.shape.as_ref())
}

/// The scene's primary song: its first audio layer
/// with a saved song shape (the board's music layer first), with that shape and its file's saved
/// `.beats`; else its first audio layer that is a song, with its beats and no shape.
pub(crate) struct SceneSong<'a> {
    pub layer: &'a Layer,
    pub shape: Option<Value>,
    pub beats: Option<Value>,
}

pub(crate) fn scene_song<'a>(
    svc: &AgentService,
    doc: &Document,
    scene: &'a Scene,
) -> Option<SceneSong<'a>> {
    let library = svc.media();
    let file_of = |layer: &Layer| {
        parse_media_source(&layer.src)
            .filter(|src| is_valid_media_id(&src.id))
            .map(|src| library.media_path(&src.id))
    };
    let music = doc.board.as_ref().map(|board| board.music.as_str());
    let audio: Vec<&Layer> = scene
        .layers
        .iter()
        .filter(|layer| layer.layer_type == LayerType::Audio && !layer.src.is_empty())
        .collect();
    let ordered = audio
        .iter()
        .filter(|layer| Some(layer.id.as_str()) == music)
        .chain(
            audio
                .iter()
                .filter(|layer| Some(layer.id.as_str()) != music),
        );
    for layer in ordered {
        let Some(path) = file_of(layer) else {
            continue;
        };
        if !may_be_song(layer, &path) {
            continue;
        }
        if let Some(shape) = saved_song_shape(&path) {
            return Some(SceneSong {
                layer,
                shape: Some(shape),
                beats: sidecar(&path, ".beats"),
            });
        }
    }
    let (layer, beats) = audio.iter().find_map(|layer| {
        let path = file_of(layer)?;
        may_be_song(layer, &path)
            .then(|| music_beats(&path))?
            .map(|beats| (*layer, beats))
    })?;
    Some(SceneSong {
        layer,
        shape: None,
        beats: Some(beats),
    })
}

fn fresh_resolver(doc: &Document) -> RefResolver {
    RefResolver::new(
        doc,
        &assign_codes(&Default::default(), doc, &Default::default()),
    )
}

fn lookup<'a>(
    doc: &'a Document,
    scene: &'a Scene,
    fonts: &'a FontRegistry,
    resolver: &'a RefResolver,
) -> TimeLookup<'a> {
    TimeLookup {
        doc,
        scene,
        fonts,
        resolver,
        skip: Default::default(),
    }
}

fn kind_word(cue: &Cue) -> String {
    serde_json::to_value(cue.kind)
        .ok()
        .and_then(|kind| kind.as_str().map(str::to_string))
        .unwrap_or_default()
}

fn set_cue(
    doc: &mut Document,
    obj: &Map<String, Value>,
    fonts: &FontRegistry,
    notes: &mut Vec<String>,
) -> Result<(), String> {
    let name = text(obj, "name").unwrap_or_default().to_string();
    // (layer, its name, media seconds, shown, the time before it was kept in the scene)
    let mut pin = None;
    let time = if let Some(layer) = text(obj, "layerId") {
        let media = finite(obj.get("media")).unwrap_or(0.0);
        let placed = footage_cue_time(doc, layer, media).map_err(plan_error)?;
        let named = doc
            .scenes
            .iter()
            .flat_map(|scene| &scene.layers)
            .find(|l| l.id == placed.layer_id)
            .map(|l| l.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| placed.layer_id.clone());
        let time = placed.time.clamp(0.0, MAX_TIME);
        pin = Some((placed.layer_id, named, media, placed.shown, placed.time));
        time
    } else {
        let at = obj.get("at").cloned().unwrap_or(Value::Null);
        match plain_seconds(&at) {
            Some(seconds) => seconds,
            None => {
                let words = at.as_str().unwrap_or_default().trim();
                let auto =
                    words == "auto" || words.starts_with("auto+") || words.starts_with("auto-");
                if auto {
                    return Err("set_cue needs a time; auto has no meaning outside a scene.".into());
                }
                // The scene that holds the named layer or animation, else the first.
                let resolver = fresh_resolver(doc);
                let target = words.split_once(':').filter(|(how, _)| *how != "cue");
                let target = target.map(|(_, name)| name.trim()).unwrap_or_default();
                let bare = target.rfind(['+', '-']).map_or(target, |at| &target[..at]);
                let holder = [target, bare].into_iter().find_map(|id| {
                    resolver
                        .scene_of_layer(id)
                        .or_else(|| resolver.owner_of_animation(id).map(|(scene, _)| scene))
                });
                let scene = doc
                    .scenes
                    .iter()
                    .find(|scene| Some(scene.id.as_str()) == holder)
                    .or(doc.scenes.first())
                    .ok_or("The project has no scene.")?;
                resolve_at(&at, &lookup(doc, scene, fonts, &resolver))?
            }
        }
    };
    let cues = doc.cues.take().unwrap_or_default();
    let same = cues.iter().find(|cue| cue.name == name);
    if let Some(same) = same.filter(|cue| cue.kind != kino_schema::CueKind::Marker) {
        let kind = kind_word(same);
        doc.cues = Some(cues);
        return Err(format!(
            "The cue {name} comes from a {kind}; choose another name for your marker."
        ));
    }
    let moved = same.is_some();
    let mut cue = json!({ "name": name, "time": round(time), "kind": "marker" });
    if let Some((layer, _, media, _, _)) = &pin {
        cue["layer"] = json!(layer);
        cue["media"] = json!(media);
    }
    let cue: Cue = serde_json::from_value(cue).map_err(|e| e.to_string())?;
    let mut next: Vec<Cue> = cues.into_iter().filter(|c| c.name != name).collect();
    next.push(cue);
    next.sort_by(|a, b| a.time.total_cmp(&b.time));
    doc.cues = Some(next);
    let place = match &pin {
        Some((_, named, media, shown, raw)) => {
            let hidden = if *shown {
                String::new()
            } else {
                format!(
                    "; the clip does not show it, it would be at {} s",
                    round(*raw)
                )
            };
            format!(" ({media} s into {named}'s file{hidden})")
        }
        None => String::new(),
    };
    let moved = if moved { " (moved)" } else { "" };
    notes.push(format!("cue {name} at {} s{place}{moved}", round(time)));
    Ok(())
}

fn remove_cue(
    doc: &mut Document,
    obj: &Map<String, Value>,
    notes: &mut Vec<String>,
) -> Result<(), String> {
    let name = text(obj, "name").unwrap_or_default();
    let cues = doc.cues.as_deref().unwrap_or_default();
    let Some(index) = cues.iter().position(|cue| cue.name == name) else {
        let names: Vec<String> = cues.iter().map(|cue| cue.name.clone()).collect();
        return Err(with_near(format!("No cue \"{name}\"."), name, &names));
    };
    if cues[index].kind != kino_schema::CueKind::Marker {
        let kind = kind_word(&cues[index]);
        return Err(format!(
            "{name} comes from a {kind}, not a marker you set; it cannot be removed here."
        ));
    }
    if let Some(cues) = doc.cues.as_mut() {
        cues.remove(index);
    }
    notes.push(format!("removed cue {name}"));
    Ok(())
}

/// Start and end times of each beat in a composed scene, derived from main-layer entrances.
fn composed_beats(scene: &Scene) -> Vec<(f64, f64)> {
    let beats: Vec<&str> = scene
        .composition
        .as_ref()
        .and_then(|c| c.get("beats")?.as_array())
        .into_iter()
        .flatten()
        .map(|beat| beat.get("id").and_then(Value::as_str).unwrap_or_default())
        .collect();
    let starts: Vec<f64> = beats
        .iter()
        .map(|beat| {
            let entrances = scene
                .layers
                .iter()
                .filter(|layer| layer.recipe.as_ref().is_some_and(|r| r.instance == *beat))
                .flat_map(|layer| &layer.animations)
                .filter(|animation| animation.kind_str() == "in")
                .map(|animation| animation.start());
            entrances
                .reduce(f64::min)
                .map_or(0.0, |first| round(first - 0.2).max(0.0))
        })
        .collect();
    (0..starts.len())
        .map(|i| {
            (
                starts[i],
                starts.get(i + 1).copied().unwrap_or(scene.duration),
            )
        })
        .collect()
}

fn make_template(
    doc: &mut Document,
    obj: &Map<String, Value>,
    notes: &mut Vec<String>,
) -> Result<(), String> {
    let index = scene_index(doc, text(obj, "sceneId").unwrap_or_default())?;
    let scene = &doc.scenes[index];
    let length = scene.duration;
    let beats = scene
        .composition
        .as_ref()
        .is_some_and(|c| c.get("beats").is_some())
        .then(|| composed_beats(scene))
        .filter(|beats| !beats.is_empty());
    let intro = finite(obj.get("intro")).unwrap_or_else(|| match &beats {
        Some(beats) if beats[0].1 < length / 2.0 => beats[0].1,
        _ => round(length * 0.15),
    });
    let outro =
        finite(obj.get("outro")).unwrap_or_else(|| match beats.as_ref().and_then(|b| b.last()) {
            Some(last) if length - last.0 < length / 2.0 => round(length - last.0),
            _ => round(length * 0.15),
        });
    if intro + outro >= length - 0.5 {
        return Err(format!(
            "intro ({intro} s) and outro ({outro} s) leave no middle in a {length} s scene; make them shorter."
        ));
    }
    let fields = match obj.get("fields").and_then(Value::as_array) {
        None => default_fields(scene),
        Some(given) => given
            .iter()
            .map(|field| given_field(scene, field))
            .collect::<Result<Vec<_>, String>>()?,
    };
    let names: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
    let names = if names.is_empty() {
        "none".to_string()
    } else {
        names.join(", ")
    };
    let note = format!(
        "template {}: {length} s, intro {} s and outro {} s keep their timing; fields {names}",
        label(scene),
        round(intro),
        round(outro)
    );
    doc.scenes[index].template = Some(SceneTemplate {
        length,
        intro: round(intro),
        outro: round(outro),
        fields,
    });
    notes.push(note);
    Ok(())
}

/// Every text (but decor) and picture, at most 12, named after its recipe part or its name.
fn default_fields(scene: &Scene) -> Vec<TemplateField> {
    let mut used: Vec<String> = Vec::new();
    let wanted = |layer: &&Layer| {
        let text = layer.layer_type == LayerType::Text && layer.role != Some(LayerRole::Decor);
        text || layer.layer_type == LayerType::Image
    };
    scene
        .layers
        .iter()
        .filter(wanted)
        .take(12)
        .map(|layer| {
            let words = match &layer.recipe {
                Some(recipe) => match &recipe.part {
                    Some(part) => format!("{}-{part}", recipe.instance),
                    None => recipe.instance.clone(),
                },
                None => layer.name.clone(),
            };
            let mut name = Some(slug(&words))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "field".into());
            let mut number = 2;
            while used.contains(&name) {
                name = format!("{}-{number}", strip_number(&name));
                number += 1;
            }
            used.push(name.clone());
            let property = if layer.layer_type == LayerType::Text {
                "text"
            } else {
                "src"
            };
            TemplateField {
                name,
                layer: layer.id.clone(),
                property: property.into(),
            }
        })
        .collect()
}

/// `name` without a trailing "-<digits>".
fn strip_number(name: &str) -> &str {
    match name.rsplit_once('-') {
        Some((base, digits))
            if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) =>
        {
            base
        }
        _ => name,
    }
}

fn given_field(scene: &Scene, field: &Value) -> Result<TemplateField, String> {
    let layer_id = field
        .get("layer")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let Some(layer) = scene.layers.iter().find(|l| l.id == layer_id) else {
        let ids: Vec<String> = scene.layers.iter().map(|l| l.id.clone()).collect();
        return Err(with_near(
            format!("No layer \"{layer_id}\" in {}.", scene.id),
            layer_id,
            &ids,
        ));
    };
    let json = serde_json::to_value(layer).map_err(|e| e.to_string())?;
    let simple = |value: &Value| !value.is_object() && !value.is_array();
    let property = field.get("property").and_then(Value::as_str);
    if let Some(property) = property.filter(|p| json.get(*p).is_some_and(simple)) {
        let name = field
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(property);
        return Ok(TemplateField {
            name: name.into(),
            layer: layer.id.clone(),
            property: property.into(),
        });
    }
    let asked = match field.get("property") {
        Some(Value::String(words)) => words.clone(),
        Some(other) => other.to_string(),
        None => "undefined".into(),
    };
    let keys: Vec<String> = json
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, value)| simple(value))
        .map(|(key, _)| key.clone())
        .collect();
    Err(with_near(
        format!(
            "{} has no simple property \"{asked}\" (text, src, fill, fontSize, \u{2026}).",
            layer.id
        ),
        &asked,
        &keys,
    ))
}

/// Changes a scene's length. Times in the first `intro` seconds stay, times in the last `outro`
/// seconds move with the end, and the middle stretches. Short animations (1 s or less) keep their
/// length, and an exit stays tied to its end.
fn retime_scene(
    doc: &mut Document,
    index: usize,
    duration: f64,
    new_scene: bool,
    notes: &mut Vec<String>,
) -> Result<(), String> {
    let scene = &doc.scenes[index];
    let length = scene.duration;
    let starts: HashMap<String, f64> = scene
        .layers
        .iter()
        .map(|l| (l.id.clone(), l.media_start))
        .collect();
    let animations_before: HashMap<String, Vec<kino_schema::Animation>> = scene
        .layers
        .iter()
        .map(|l| (l.id.clone(), l.animations.clone()))
        .collect();
    let (intro, outro) = match &scene.template {
        Some(template) => (template.intro, template.outro),
        None => (round(length * 0.15), round(length * 0.15)),
    };
    if duration < intro + outro + 0.5 {
        return Err(format!(
            "A {duration} s scene leaves no middle between the {intro} s intro and {outro} s outro; make it at least {} s.",
            round(intro + outro + 0.5)
        ));
    }
    let scale = (duration - intro - outro) / (length - intro - outro);
    let map = |time: f64| {
        round(if time <= intro {
            time
        } else if time >= length - outro {
            time + duration - length
        } else {
            intro + (time - intro) * scale
        })
    };
    let clamp = |time: f64| time.max(0.0).min(duration);
    let retime_list =
        |list: &[kino_schema::Animation]| -> Result<Vec<kino_schema::Animation>, String> {
            let mut out = Vec::with_capacity(list.len());
            for animation in list {
                let mut value = serde_json::to_value(animation).map_err(|e| e.to_string())?;
                if let Some(item) = value.as_object_mut()
                    && let Some(start) = item.get("start").and_then(Value::as_f64)
                {
                    let kind = item.get("kind").and_then(Value::as_str).unwrap_or_default();
                    let number = |v: &Value, key: &str| v.get(key).and_then(Value::as_f64);
                    let span = if kind == "composed" {
                        item.get("animations")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .map(|m| {
                                number(m, "start").unwrap_or(0.0)
                                    + number(m, "duration").unwrap_or(0.0)
                            })
                            .fold(0.0, f64::max)
                    } else {
                        item.get("duration").and_then(Value::as_f64).unwrap_or(0.0)
                    };
                    let end = start + span;
                    if kind == "composed" || span <= 1.0 {
                        let moved = if kind == "out" {
                            map(end) - span
                        } else {
                            map(start)
                        };
                        item.insert(
                            "start".into(),
                            json!(round(clamp(moved.min(duration - span)))),
                        );
                    } else {
                        let start = clamp(map(start));
                        let next = round((clamp(map(end)) - start).max(0.05));
                        item.insert("start".into(), json!(start));
                        item.insert("duration".into(), json!(next));
                        if let Some(behavior) = item.get("behavior") {
                            let spec: BehaviorSpec = serde_json::from_value(behavior.clone())
                                .map_err(|e| e.to_string())?;
                            let spec = retime_behavior(&spec, span, next);
                            let spec = serde_json::to_value(spec).map_err(|e| e.to_string())?;
                            item.insert("behavior".into(), spec);
                        }
                    }
                }
                out.push(serde_json::from_value(value).map_err(|e| e.to_string())?);
            }
            Ok(out)
        };
    let label = label(scene);
    let scene = &mut doc.scenes[index];
    for layer in &mut scene.layers {
        layer.animations = retime_list(&layer.animations)?;
        // A component plays its scene from componentStart, and a video or sound plays from
        // mediaStart: both move like the Show around them.
        if layer.layer_type == LayerType::Component
            && let Some(start) = layer.component_start
        {
            layer.component_start = Some(map(start));
        }
        if has_media_play(layer) {
            layer.media_start = map(layer.media_start);
        }
    }
    scene.background_animations = retime_list(&scene.background_animations)?;
    for assertion in scene.assertions.iter_mut().flatten() {
        if let Some(time) = assertion.time {
            assertion.time = Some(clamp(map(time)));
        }
    }
    // Planned stills move with the moments they cover; one squeezed to nothing, or onto the one
    // before it, is dropped (rests may not touch).
    if let Some(rests) = scene.rests.take() {
        let moved: Vec<SceneRest> = rests
            .iter()
            .map(|rest| SceneRest {
                at: clamp(map(rest.at)),
                until: clamp(map(rest.until)),
            })
            .collect();
        let kept: Vec<SceneRest> = moved
            .iter()
            .enumerate()
            .filter(|(i, rest)| rest.until > rest.at && (*i == 0 || rest.at > moved[i - 1].until))
            .map(|(_, rest)| rest.clone())
            .collect();
        scene.rests = (!kept.is_empty()).then_some(kept);
    }
    // Bent time is stretched with the motion it bends.
    for knot in scene.time_bend.iter_mut().flat_map(|bend| &mut bend.knots) {
        (knot[0], knot[1]) = (map(knot[0]), map(knot[1]));
    }
    scene.duration = round(duration);
    if let Some(template) = scene.template.as_mut() {
        template.length = round(duration);
    }
    if let Some(composition) = scene.composition.as_mut().and_then(Value::as_object_mut) {
        composition.insert("duration".into(), json!(round(duration)));
    }
    notes.push(format!(
        "retime {label}: {length} s \u{2192} {} s (first {intro} s and last {outro} s keep their timing)",
        round(duration)
    ));
    // Beat and onset cues found in a sound move with it (a new scene's sounds have none yet).
    if !new_scene {
        let id = doc.scenes[index].id.clone();
        if let Some(note) = move_beat_cues(doc, &id, &starts, length, Some(&animations_before)) {
            notes.push(note);
        }
    }
    Ok(())
}

/// A composed scene (not a template) is composed again at the new length, as compose does.
async fn compose_again(
    svc: &AgentService,
    doc: &Document,
    scene: &str,
    duration: f64,
) -> Result<Reached, String> {
    let state = svc
        .agent_state()
        .read(&doc.id)
        .await
        .map_err(|e| e.to_string())?;
    let brief = crate::brief::load_brief(&state);
    let style = brief.style.as_ref();
    let mut fonts = FontRegistry::with_bundled();
    let media = StageMedia::new(svc.media());
    media.register_fonts(&mut fonts, doc);
    media.register_families(&mut fonts, picked_families(doc, style));
    let resolver = fresh_resolver(doc);
    let (look_told, records) = (Cell::new(false), OnceCell::new());
    let builder = SceneBuilder {
        doc,
        fonts: &fonts,
        library: svc.media(),
        style,
        resolver: &resolver,
        look_told: &look_told,
        records: &records,
    };
    let op = json!({ "type": "compose", "sceneId": scene, "duration": duration });
    let expansion = builder.expand(&op)?;
    let applied = apply_operations(doc, &expansion.operations, &OperationContext::default())
        .map_err(|e| e.to_string())?;
    Ok(Reached {
        document: applied.document,
        notes: expansion.notes,
    })
}

fn animation_ids(list: Option<&Value>, out: &mut Vec<String>) {
    for animation in list.and_then(Value::as_array).into_iter().flatten() {
        if let Some(id) = animation.get("id").and_then(Value::as_str) {
            out.push(id.to_string());
        }
        animation_ids(animation.get("animations"), out);
    }
}

/// The new ID of every copied layer and animation: "title"
/// becomes "title<suffix>" and its "title.in" becomes "title<suffix>.in".
fn copied_ids(layers: &[Value], suffix: &str) -> BTreeMap<String, String> {
    let id_of = |layer: &Value| layer["id"].as_str().unwrap_or_default().to_string();
    let mut map: BTreeMap<String, String> = layers
        .iter()
        .map(|layer| (id_of(layer), format!("{}{suffix}", id_of(layer))))
        .collect();
    for layer in layers {
        let id = id_of(layer);
        let new_id = map.get(&id).cloned().unwrap_or_default();
        let mut ids = Vec::new();
        animation_ids(layer.get("animations"), &mut ids);
        for animation in ids {
            let renamed = match animation.strip_prefix(&format!("{id}.")) {
                Some(rest) => format!("{new_id}.{rest}"),
                None if is_uuid_like(&animation) => uuid::Uuid::new_v4().to_string(),
                None => format!("{animation}{suffix}"),
            };
            map.insert(animation, renamed);
        }
    }
    map
}

fn copy_layers(layers: &[Value], map: &BTreeMap<String, String>) -> Vec<Value> {
    fn rename(item: &mut Value, key: &str, map: &BTreeMap<String, String>) {
        let next = item
            .get(key)
            .and_then(Value::as_str)
            .and_then(|id| map.get(id));
        if let Some(next) = next.cloned() {
            item[key] = json!(next);
        }
    }
    fn each_animation(list: Option<&mut Value>, map: &BTreeMap<String, String>) {
        for animation in list.and_then(Value::as_array_mut).into_iter().flatten() {
            rename(animation, "id", map);
            each_animation(animation.get_mut("animations"), map);
        }
    }
    let mut copies = layers.to_vec();
    for copy in &mut copies {
        rename(copy, "id", map);
        rename(copy, "parentId", map);
        if let Some(recipe) = copy.get_mut("recipe").filter(|r| r.is_object()) {
            rename(recipe, "instance", map);
        }
        each_animation(copy.get_mut("animations"), map);
    }
    copies
}

fn type_word(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::String(_)) => "string",
        Some(Value::Number(_)) => "number",
        Some(Value::Bool(_)) => "boolean",
        Some(_) => "object",
    }
}

fn use_template(
    svc: &AgentService,
    doc: &mut Document,
    obj: &Map<String, Value>,
    fonts: &FontRegistry,
    notes: &mut Vec<String>,
) -> Result<(), String> {
    let source_index = scene_index(doc, text(obj, "template").unwrap_or_default())?;
    let source = &doc.scenes[source_index];
    let Some(template) = &source.template else {
        return Err(format!(
            "{0} is not a template; make_template {{scene:\"{0}\"}} makes it one.",
            source.id
        ));
    };
    let id = text(obj, "newSceneId").unwrap_or_default().to_string();
    if doc.scenes.iter().any(|scene| scene.id == id) {
        return Err(format!("A scene {id} exists already."));
    }
    let taken = ids_in_document(doc, None);
    let layers: Vec<Value> = source
        .layers
        .iter()
        .map(serde_json::to_value)
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    let base = id_base(source);
    let clashes = |suffix: &str| {
        copied_ids(&layers, suffix)
            .values()
            .any(|c| taken.contains(c))
    };
    let suffix = match id.strip_prefix(&base) {
        Some(rest) if !rest.is_empty() && !clashes(rest) => rest.to_string(),
        _ => format!("-{id}"),
    };
    let map = copied_ids(&layers, &suffix);
    if let Some(clash) = map.values().find(|value| taken.contains(*value)) {
        return Err(format!(
            "The ID {clash} is already used; give use_template another id."
        ));
    }
    let mut scene = source.clone();
    let (x, y) = kino_ops::components::next_scene_position(&doc.scenes);
    (scene.canvas_x, scene.canvas_y) = (Some(x), Some(y));
    scene.id = id.clone();
    scene.name = match text(obj, "name") {
        Some(name) => name.to_string(),
        None => new_scene_name(&source.name),
    };
    scene.variant = None;
    let mut copies = copy_layers(&layers, &map);
    let renamed = |id: &str| map.get(id).cloned().unwrap_or_else(|| id.to_string());
    for assertion in scene.assertions.iter_mut().flatten() {
        assertion.target = renamed(&assertion.target);
        assertion.other = assertion.other.as_deref().map(renamed);
    }
    let mut fields = template.fields.clone();
    for field in &mut fields {
        field.layer = renamed(&field.layer);
    }
    if let Some(composition) = scene.composition.as_mut().and_then(Value::as_object_mut) {
        for beat in composition
            .get_mut("beats")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            if let Some(beat_id) = beat.get("id").and_then(Value::as_str) {
                beat["id"] = json!(format!("{beat_id}{suffix}"));
            }
        }
        let backdrop: Vec<String> = composition
            .get("backdrop")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(renamed)
            .collect();
        composition.insert("backdrop".into(), json!(backdrop));
    }
    let empty = Map::new();
    let values = obj
        .get("values")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let names: Vec<String> = fields.iter().map(|f| f.name.clone()).collect();
    let resolver = fresh_resolver(doc);
    let (look_told, records) = (Cell::new(false), OnceCell::new());
    let builder = SceneBuilder {
        doc,
        fonts,
        library: svc.media(),
        style: None,
        resolver: &resolver,
        look_told: &look_told,
        records: &records,
    };
    for (name, value) in values {
        let Some(field) = fields.iter().find(|f| &f.name == name) else {
            return Err(with_near(
                format!(
                    "The template has no field \"{name}\". Fields: {}.",
                    names.join(", ")
                ),
                name,
                &names,
            ));
        };
        let Some(layer) = copies.iter_mut().find(|l| l["id"] == field.layer.as_str()) else {
            return Err(format!("No layer \"{}\" in {id}.", field.layer));
        };
        if field.property == "src" && layer["type"] == "image" {
            let asked = match value {
                Value::String(words) => words.clone(),
                other => other.to_string(),
            };
            let found = builder.media(&asked).map_err(|e| e.to_string())?;
            layer["src"] = json!(found.src);
        } else {
            let now = type_word(layer.get(&field.property));
            if type_word(Some(value)) != now {
                let takes = if now == "string" {
                    "text".to_string()
                } else {
                    format!("a {now}")
                };
                return Err(format!("{name} takes {takes}."));
            }
            layer[field.property.as_str()] = value.clone();
        }
    }
    let template = scene.template.as_mut().expect("the source is a template");
    template.fields = fields;
    scene.layers = copies
        .into_iter()
        .map(serde_json::from_value)
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    // Copy that changes no longer matches what the recipe or composition was given.
    if !values.is_empty() {
        scene.composition = None;
    }
    let set = if values.is_empty() {
        String::new()
    } else {
        let keys: Vec<&str> = values.keys().map(String::as_str).collect();
        format!(", set {}", keys.join(", "))
    };
    notes.push(format!(
        "use_template {} \u{2192} {id}{set}",
        label(&doc.scenes[source_index])
    ));
    let length = scene.duration;
    doc.scenes.insert(source_index + 1, scene);
    if let Some(duration) = finite(obj.get("duration")).filter(|d| *d != length) {
        retime_scene(doc, source_index + 1, duration, true, notes)?;
    }
    Ok(())
}
