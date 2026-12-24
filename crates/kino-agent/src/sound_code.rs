//! `make_sound {name, code, dur, at?, inputs?, watch?, params?, data?}`: a sound the agent writes as
//! JavaScript, made sample by sample in the script sandbox (no network, no files, fixed random
//! numbers), so a video's sounds need not come from a list.
//!
//! The flow: the code goes after kino's sound kit (`sound_code/kit.js`), with the recordings it
//! names and what the picture does at each frame (`watch`) -> the sandbox fills the samples and
//! hands them back as a picture, one 24-bit sample per pixel -> a WAV file in the media library
//! -> an audio layer at `at`. The code stays on the layer (`soundCode`), so the same name with
//! new params makes it again, and the same call gives the file made before.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

use kino_audio_plan::common::{TAIL_FADE, anim_touches_volume};
use kino_ops::{OperationContext, UploadedMediaRecord, apply_operations};
use kino_schema::{Animation, Document, Layer, LayerType, Scene};
use kino_store::{MediaRecord, parse_media_source};
use kino_text::FontRegistry;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::AgentService;
use crate::reach_ops::Reached;
use crate::refs::{RefKind, RefResolver, assign_codes};
use crate::stage_media::StageMedia;

pub const HELP: &str = "make_sound {name, code, dur, at?, volume?, inputs?:{key: layer|media | {layer|media, from?, to?}}, watch?: true|layer, params?:{key: number}, data?:[list]}: a sound you write as JavaScript. code defines sample(t), called 48000 times a second in order and giving a number (-1 to 1) or [left, right], or sound(L, R), which fills both channels itself. In reach: SR, DUR, params by name, inputs by name as recordings (bell(t) is the sound at t s; bell.dur), data lists by name (bites[i], bites_at(AT + t)), beats, bars and cues.<name> in the sound's own seconds, and with watch pic(t): {light, motion, x, y, warm} of the picture (or of one layer) at that moment, so the sound does what the picture does. The same name again replaces the sound; leave code out to keep it and change params. library {topic:\"guide\", name:\"sound-code\"} has the kit (modes, string, convolve, room, filters) and examples.";

const KIT: &str = include_str!("sound_code/kit.js");
const RATE: u32 = 48_000;
const MOST_SECONDS: f64 = 60.0;
/// All the recordings one sound reads.
const MOST_INPUT_SECONDS: f64 = 120.0;
const MOST_CODE: usize = 24_000;
/// Samples per row of the picture that carries them.
const ROW: usize = 2048;
const LIMIT_MS: u64 = 30_000;
/// The field on an audio layer that keeps the call which made its sound.
const KEPT: &str = "soundCode";
/// In it, which rows the sound was made from.
const ROWS: &str = "rows";

/// Chooses the new layer's id and turns the layers it names into ids.
pub(crate) fn prepare(obj: &mut Map<String, Value>, resolver: &mut RefResolver) {
    if let Some(Value::Object(inputs)) = obj.get_mut("inputs") {
        for given in inputs.values_mut() {
            let slot = match given {
                Value::Object(fields) => match fields.get_mut("layer") {
                    Some(layer) => layer,
                    None => continue,
                },
                plain => plain,
            };
            layer_id(slot, resolver);
        }
    }
    if let Some(watch) = obj.get_mut("watch") {
        layer_id(watch, resolver);
    }
    if let Some(at) = obj.get("at") {
        let at = crate::timeline_ops::at_with_ids(at, resolver);
        obj.insert("at".into(), at);
    }
    let (Some(name), Some(scene)) = (
        obj.get("name").and_then(Value::as_str).map(str::to_string),
        obj.get("sceneId")
            .and_then(Value::as_str)
            .map(str::to_string),
    ) else {
        return;
    };
    if !resolver.layer_name_taken(&name) {
        let id = uuid::Uuid::new_v4().to_string();
        resolver.declare_layer(id.clone(), scene, name);
        obj.insert("newId".into(), json!(id));
    }
}

fn layer_id(slot: &mut Value, resolver: &RefResolver) {
    if let Some(id) = (slot.as_str()).and_then(|raw| resolver.resolve(raw, RefKind::Layer).ok()) {
        *slot = json!(id);
    }
}

pub(crate) async fn apply(
    svc: &AgentService,
    doc: &Document,
    op: &Value,
    fonts: Option<&FontRegistry>,
) -> Result<Reached, String> {
    let scene_id = text(op, "sceneId").unwrap_or_default();
    let scene = (doc.scenes.iter())
        .find(|s| s.id == scene_id)
        .ok_or("make_sound needs a scene.")?;
    let name = text(op, "name").or(text(op, "layerId")).ok_or(
        "make_sound needs name: what the sound is, such as \"ring\". The same name again replaces it.",
    )?;
    let (old, free) = sound_named(scene, &name);
    let mut notes = Vec::new();
    if free != name && old.is_none_or(|layer| layer.id != name) {
        notes.push(format!(
            "named \"{free}\", because \"{name}\" is another layer"
        ));
    }
    let name = free;
    let before = old.and_then(|l| l.extra.get(KEPT));
    let given = |key: &str| {
        op.get(key)
            .filter(|v| !v.is_null())
            .or_else(|| before.and_then(|kept| kept.get(key)))
            .filter(|v| !v.is_null())
            .cloned()
    };
    let code = given("code")
        .and_then(|v| v.as_str().map(str::to_string))
        .ok_or("make_sound needs code: function sample(t) { return ...; }.")?;
    if code.len() > MOST_CODE {
        return Err(format!("The code is over {MOST_CODE} characters."));
    }
    let at = match (op.get("at").filter(|v| !v.is_null()), old) {
        (Some(at), _) => seconds_of(at, svc, doc, scene, fonts).await?,
        (None, Some(layer)) => layer.media_start,
        (None, None) => 0.0,
    };
    if !(0.0..scene.duration).contains(&at) {
        return Err(format!(
            "at is {} s, outside the scene (0 to {} s).",
            round(at),
            round(scene.duration)
        ));
    }
    let dur = match given("dur").or_else(|| given("duration")) {
        Some(dur) => dur
            .as_f64()
            .ok_or("dur is the sound's length in seconds.")?,
        None => scene.duration - at,
    };
    if !(0.02..=MOST_SECONDS).contains(&dur) {
        return Err(format!(
            "dur is 0.02 to {MOST_SECONDS} s; it is {}.",
            round(dur)
        ));
    }
    let mut params = Map::new();
    for from in [before.and_then(|kept| kept.get("params")), op.get("params")] {
        params.extend(from.and_then(Value::as_object).cloned().unwrap_or_default());
    }
    if let Some((key, _)) = params.iter().find(|(_, v)| !v.is_number()) {
        return Err(format!("params.{key} is a number."));
    }
    let inputs = given("inputs").unwrap_or(json!({}));
    let tapes = read_inputs(svc, scene, &inputs)?;
    let data = kino_ops::data_names(given("data").as_ref()).map_err(|e| e.to_string())?;
    let lists = rows_of(doc, scene, &data)?;
    let names: Vec<&String> = params.keys().chain(tapes.keys()).collect();
    if let Some(bad) = names.iter().find(|n| !is_word(n)) {
        return Err(format!(
            "\"{bad}\" cannot be a name in code: use letters, digits and _."
        ));
    }
    let watch = given("watch").filter(|w| *w != json!(false));
    let picture = match &watch {
        Some(watch) => {
            let own = old.map(|l| l.id.as_str());
            Some(watched(svc, doc, scene, watch, own, at, dur).await?)
        }
        None => None,
    };
    let (script, first_line) = script(
        doc,
        &code,
        &params,
        &tapes,
        &lists,
        picture.as_deref(),
        (at, dur),
    );

    let mut hash = Sha256::new();
    hash.update(&script);
    for (name, tape) in &tapes {
        hash.update(name);
        hash.update(&tape.pcm);
    }
    let key: String = hash.finalize()[..16]
        .iter()
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        });
    // The same sound being made ahead (`ahead`) is waited for, not made twice.
    let _alone = crate::ahead::alone(&key).await;
    let records = svc.media().read_all_records().unwrap_or_default();
    // What the project's first made sound says about the ear model is not said again.
    let first = !(records.iter()).any(|r| {
        r.extra.contains_key("soundKey") && r.project_id.as_deref() == Some(doc.id.as_str())
    });
    let known = (records.into_iter()).find(|r| {
        r.extra.get("soundKey").and_then(Value::as_str) == Some(&key)
            && svc.media().media_path(&r.id).is_file()
    });
    if let Some(picture) = &picture {
        notes.push(shown(picture, at));
    }
    let record = match known {
        Some(record) => record,
        None => {
            let count = (dur * f64::from(RATE)).round() as usize;
            let models = (tapes.into_iter())
                .map(|(name, tape)| (name, tape.pcm))
                .collect();
            let made = tokio::task::spawn_blocking(move || run(script, first_line, count, models))
                .await
                .map_err(|e| format!("make_sound stopped: {e}"))??;
            notes.extend(turned_down(&made, at));
            save(svc, doc, &name, &key, &made.samples).await?
        }
    };
    let file = svc.media().media_path(&record.id);
    notes.push(heard(svc, file, at, dur, first).await);

    let mut kept =
        json!({ "code": code, "dur": dur, "params": params, "inputs": inputs, "watch": watch });
    if !data.is_empty() {
        kept["data"] = json!(data);
        kept[ROWS] = json!(key_of(&lists));
    }
    let mut next = place(doc, op, scene, old, &name, &record, at, dur)?;
    let layer = (next.scenes.iter_mut())
        .filter(|s| s.id == scene_id)
        .flat_map(|s| s.layers.iter_mut())
        .find(|l| l.src.contains(&record.id) && l.name == name);
    if let Some(layer) = layer {
        let others = |a: &&Animation| anim_touches_volume(a) && a.name() != TAIL_FADE;
        let moves: Vec<String> = (layer.animations.iter().filter(others))
            .map(|a| format!("\"{}\" at {} s", a.name(), round(a.start())))
            .collect();
        if !moves.is_empty() {
            notes.push(format!(
                "keeps the volume moves of the sound before it: {} (delete_animation takes one away)",
                moves.join(", ")
            ));
        }
        layer.extra.insert(KEPT.into(), kept);
    }
    Ok(Reached {
        document: next,
        notes: vec![format!("sound \"{name}\": {}", notes.join(" | "))],
    })
}

/// The sound layer `name` means and its name. When another kind of layer has the name, the sound
/// is the one called "<name> sound", there already or not.
fn sound_named<'a>(scene: &'a Scene, name: &str) -> (Option<&'a Layer>, String) {
    let called = |name: &str| {
        let same = |l: &&Layer| l.id == name || l.name == name;
        let sound = |l: &&Layer| l.layer_type == LayerType::Audio;
        let found = scene.layers.iter().filter(same).find(sound);
        found.or_else(|| scene.layers.iter().find(same))
    };
    let mut free = name.to_string();
    let mut nth = 1;
    loop {
        match called(&free) {
            None => return (None, free),
            Some(layer) if layer.layer_type == LayerType::Audio => {
                return (Some(layer), layer.name.clone());
            }
            Some(_) if nth == 1 => free = format!("{name} sound"),
            Some(_) => free = format!("{name} sound {nth}"),
        }
        nth += 1;
    }
}

type Lists = BTreeMap<String, Vec<Vec<f64>>>;

/// The rows of each list a sound reads, by the name its code uses.
fn rows_of(
    doc: &Document,
    scene: &Scene,
    data: &BTreeMap<String, String>,
) -> Result<Lists, String> {
    let read = |(name, list): (&String, &String)| {
        let rows = doc.data_rows(&scene.id, list).ok_or_else(|| {
            let missing = kino_ops::missing_list(doc, name, list);
            format!("The sound reads {missing}")
        })?;
        Ok((name.clone(), rows.into_owned()))
    };
    data.iter().map(read).collect()
}

fn key_of(lists: &Lists) -> String {
    let digest = Sha256::digest(json!(lists).to_string());
    digest[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether a layer is a sound written in code.
pub(crate) fn is_made(layer: &Layer) -> bool {
    layer.extra.contains_key(KEPT)
}

/// The lists the programs and the made sounds of `scene` read.
pub(crate) fn lists_read(scene: &Scene) -> BTreeSet<String> {
    let mut lists = kino_ops::lists_read(scene);
    for layer in &scene.layers {
        let data = layer.extra.get(KEPT).and_then(|kept| kept.get("data"));
        lists.extend(kino_ops::data_names(data).unwrap_or_default().into_values());
    }
    lists
}

/// Makes each sound again whose lists are not the rows it was made from.
pub(crate) async fn follow_lists(
    svc: &AgentService,
    before: &Document,
    doc: &mut Document,
) -> Vec<String> {
    let mut stale = Vec::new();
    for scene in &doc.scenes {
        for layer in &scene.layers {
            let Some(made_from) = layer.extra.get(KEPT).and_then(|kept| kept.get(ROWS)) else {
                continue;
            };
            let data = kino_ops::data_names(layer.extra[KEPT].get("data")).unwrap_or_default();
            let now = rows_of(doc, scene, &data);
            // Rows that were already gone, or already new, before this edit were told then.
            let was = rows_of(before, scene, &data);
            if now
                .as_ref()
                .is_ok_and(|rows| json!(key_of(rows)) != *made_from)
                || (now.is_err() && was.is_ok())
            {
                stale.push((
                    layer.name.clone(),
                    json!({ "sceneId": scene.id, "name": layer.id }),
                ));
            }
        }
    }
    let mut notes = Vec::new();
    for (name, op) in stale {
        match Box::pin(apply(svc, doc, &op, None)).await {
            Ok(made) => {
                *doc = made.document;
                notes.extend(made.notes);
            }
            Err(e) => notes.push(format!("sound \"{name}\" stays as it was. {e}")),
        }
    }
    notes
}

/// Puts the made file on the timeline: a new audio layer, or the sound of the one it replaces.
#[allow(clippy::too_many_arguments)]
fn place(
    doc: &Document,
    op: &Value,
    scene: &Scene,
    old: Option<&Layer>,
    name: &str,
    record: &MediaRecord,
    at: f64,
    dur: f64,
) -> Result<Document, String> {
    let src = (record.src.clone()).unwrap_or_else(|| format!("/api/media/{}", record.id));
    let mut ctx = OperationContext::default();
    ctx.media_by_id.insert(
        record.id.clone(),
        UploadedMediaRecord {
            id: record.id.clone(),
            src: src.clone(),
            mime: record.mime.clone().unwrap_or_default(),
            name: record.name.clone(),
            duration: Some(dur),
            animated: None,
            frame_count: None,
            measurement_succeeded: None,
            log: None,
        },
    );
    let mut properties = json!({ "mediaStart": at, "mediaDuration": dur.min(scene.duration - at),
        "mediaOffset": 0.0 });
    if let Some(volume) = op.get("volume").filter(|v| !v.is_null()) {
        properties["volume"] = volume.clone();
    }
    let ops = match old {
        Some(layer) => vec![
            json!({ "type": "replace_media", "sceneId": scene.id, "layerId": layer.id, "mediaId": record.id }),
            json!({ "type": "update_layer", "sceneId": scene.id, "layerId": layer.id, "properties": properties }),
        ],
        None => {
            properties["id"] = op
                .get("newId")
                .cloned()
                .unwrap_or_else(|| json!(uuid::Uuid::new_v4().to_string()));
            properties["name"] = json!(name);
            properties["src"] = json!(src);
            properties["mediaSourceDuration"] = json!(dur);
            vec![
                json!({ "type": "add_layer", "sceneId": scene.id, "layerType": "audio", "properties": properties }),
            ]
        }
    };
    apply_operations(doc, &ops, &ctx)
        .map(|done| done.document)
        .map_err(|e| e.to_string())
}

// ------------------------------------------------------------- what the code is given

struct Tape {
    /// 16-bit left and right samples at `RATE`.
    pcm: Vec<u8>,
}

fn read_inputs(
    svc: &AgentService,
    scene: &Scene,
    inputs: &Value,
) -> Result<BTreeMap<String, Tape>, String> {
    let inputs = inputs
        .as_object()
        .ok_or("inputs is {name: layer or media}.")?;
    let mut tapes = BTreeMap::new();
    let mut whole = 0.0;
    for (name, given) in inputs {
        let wanted = given
            .as_str()
            .or_else(|| given.get("layer").and_then(Value::as_str))
            .or_else(|| given.get("media").and_then(Value::as_str))
            .ok_or_else(|| {
                format!("inputs.{name} is a layer, a media file, or {{layer|media, from, to}}.")
            })?;
        let layer = (scene.layers.iter()).find(|l| l.id == wanted || l.name == wanted);
        let (file, from, to) = match layer {
            Some(layer) => (
                crate::audio_measure::library_file(svc, layer),
                layer.media_offset,
                layer.media_offset + layer.media_duration.max(0.05),
            ),
            None => (media_file(svc, wanted), 0.0, MOST_SECONDS),
        };
        let file = file.ok_or_else(|| {
            format!("inputs.{name}: no layer or media file \"{wanted}\" with sound.")
        })?;
        let number = |key: &str, or: f64| given.get(key).and_then(Value::as_f64).unwrap_or(or);
        let (from, to) = (number("from", from).max(0.0), number("to", to));
        let sound = kino_audio::decode_media_sound(&file, RATE)
            .map_err(|e| format!("inputs.{name}: kino could not read the sound: {e}"))?
            .ok_or_else(|| format!("inputs.{name}: \"{wanted}\" has no sound."))?;
        let place = |t: f64| ((t * f64::from(RATE)) as usize).min(sound.left.len());
        let (a, b) = (place(from), place(to));
        if b <= a {
            return Err(format!(
                "inputs.{name}: nothing from {} to {} s; the file is {} s long.",
                round(from),
                round(to),
                round(sound.left.len() as f64 / f64::from(RATE))
            ));
        }
        whole += (b - a) as f64 / f64::from(RATE);
        if whole > MOST_INPUT_SECONDS {
            return Err(format!(
                "The inputs are over {MOST_INPUT_SECONDS} s of sound; give from and to."
            ));
        }
        let pcm = (sound.left[a..b].iter())
            .zip(&sound.right[a..b])
            .flat_map(|(l, r)| [*l, *r])
            .flat_map(|v| ((v.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes())
            .collect();
        tapes.insert(name.clone(), Tape { pcm });
    }
    Ok(tapes)
}

fn media_file(svc: &AgentService, wanted: &str) -> Option<PathBuf> {
    let id = parse_media_source(wanted).map(|source| source.id);
    let records = svc.media().read_all_records().ok()?;
    let record = (records.iter()).find(|r| {
        Some(&r.id) == id.as_ref()
            || r.id == wanted
            || r.name
                .as_deref()
                .is_some_and(|n| n.eq_ignore_ascii_case(wanted))
    })?;
    Some(svc.media().media_path(&record.id)).filter(|file| file.is_file())
}

/// Frames a second `watch` reads the picture at.
const WATCH_FPS: f64 = 30.0;
const WATCH_EDGE: u32 = 64;
type Seen = [f32; 5];
/// The last pictures read, so changing only the code draws nothing again.
static WATCHED: Mutex<Vec<(String, Vec<Seen>)>> = Mutex::new(Vec::new());
const WATCHED_KEPT: usize = 4;

/// What the picture does at each frame of the sound: [light, motion, x, y, warm].
async fn watched(
    svc: &AgentService,
    doc: &Document,
    scene: &Scene,
    watch: &Value,
    own: Option<&str>,
    at: f64,
    dur: f64,
) -> Result<Vec<Seen>, String> {
    let only = match watch {
        Value::Bool(_) => None,
        Value::String(name) => Some(
            (scene.layers.iter())
                .find(|l| l.id == *name || l.name == *name)
                .ok_or_else(|| format!("watch: no layer \"{name}\" in this scene."))?,
        ),
        _ => return Err("watch is true (the whole picture) or a layer.".into()),
    };
    let mut doc = doc.clone();
    let mut scene = scene.clone();
    // Programs hear the other sounds; this one must not drive the picture that drives it.
    scene.layers.retain(|l| Some(l.id.as_str()) != own);
    let hide: Vec<String> = match only {
        Some(only) => (scene.layers.iter())
            .filter(|l| l.id != only.id && !is_above(&scene, only, &l.id))
            .map(|l| l.id.clone())
            .collect(),
        None => Vec::new(),
    };
    for kept in &mut doc.scenes {
        if kept.id == scene.id {
            *kept = scene.clone();
        }
    }
    let text =
        serde_json::to_string(&(&doc.scenes, &doc.data_lists, &hide, at, dur)).unwrap_or_default();
    let key = format!("{:x}", Sha256::digest(text));
    let kept = || WATCHED.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, seen)) = kept().iter().find(|(k, _)| *k == key) {
        return Ok(seen.clone());
    }
    let media = StageMedia::new(svc.media());
    let seen = tokio::task::spawn_blocking(move || {
        let end = (at + dur).min(scene.duration);
        let count = ((end - at) * WATCH_FPS).ceil().max(1.0) as usize;
        let times: Vec<f64> = (0..count).map(|i| at + i as f64 / WATCH_FPS).collect();
        crate::look::render_hidden(&media, &doc, &scene, &times, WATCH_EDGE, &hide)
            .map(|frames| measure(&frames))
            .map_err(|e| format!("watch could not draw the picture: {e}"))
    })
    .await
    .map_err(|e| format!("watch stopped: {e}"))??;
    let mut list = kept();
    if list.len() >= WATCHED_KEPT {
        list.remove(0);
    }
    list.push((key, seen.clone()));
    drop(list);
    Ok(seen)
}

/// Whether `id` is a group that holds `layer`.
fn is_above(scene: &Scene, layer: &Layer, id: &str) -> bool {
    let mut parent = layer.parent_id.clone();
    for _ in 0..scene.layers.len() {
        match parent {
            Some(up) if up == id => return true,
            Some(up) => {
                parent = (scene.layers.iter())
                    .find(|l| l.id == up)
                    .and_then(|l| l.parent_id.clone());
            }
            None => return false,
        }
    }
    false
}

fn measure(frames: &[kino_render_gpu::ffmpeg_pipe::RgbaFrameBuffer]) -> Vec<Seen> {
    let mut seen: Vec<Seen> = Vec::with_capacity(frames.len());
    let (mut x, mut y) = (0.5_f32, 0.5_f32);
    for (i, frame) in frames.iter().enumerate() {
        let old = &frames[i.saturating_sub(1)];
        let (w, h) = (frame.width.max(1) as usize, frame.height.max(1) as usize);
        let (mut light, mut warm, mut moved, mut mx, mut my) = (0.0, 0.0, 0.0, 0.0, 0.0);
        let pixels = frame.data.as_chunks::<4>().0.iter();
        for (n, (p, q)) in pixels.zip(old.data.as_chunks::<4>().0).enumerate() {
            let of = |c: usize| f32::from(p[c]) / 255.0;
            light += 0.2126 * of(0) + 0.7152 * of(1) + 0.0722 * of(2);
            warm += of(0) - of(2);
            let change = (0..3).map(|c| f32::from(p[c].abs_diff(q[c]))).sum::<f32>() / 765.0;
            // Grain and rounding are not motion.
            let change = (change - 0.02).max(0.0);
            moved += change;
            mx += change * (n % w) as f32;
            my += change * (n / w) as f32;
        }
        let count = (w * h) as f32;
        if moved > 0.0 {
            (x, y) = (mx / moved / w as f32, my / moved / h as f32);
        }
        // A cut or a flash reads as 1; a small thing crossing the frame as about 0.1 to 0.3.
        let motion = (moved / count * 8.0).min(1.0).sqrt();
        seen.push([light / count, motion, x, y, warm / count]);
    }
    seen
}

/// The module the sandbox runs, and the line of it the agent's first line is on.
fn script(
    doc: &Document,
    code: &str,
    params: &Map<String, Value>,
    tapes: &BTreeMap<String, Tape>,
    lists: &Lists,
    picture: Option<&[Seen]>,
    (at, dur): (f64, f64),
) -> (String, usize) {
    let mut js = format!("const SR = {RATE}, DUR = {dur}, AT = {at};\n{KIT}");
    let (mut beats, mut bars) = (Vec::new(), Vec::new());
    if let Some(rhythm) = doc.rhythm.as_ref().filter(|r| r.bpm > 1.0) {
        let beat = 60.0 / rhythm.bpm;
        let first = ((at - rhythm.offset) / beat - 1e-6).ceil() as i64;
        for n in first..first + 1000 {
            let t = rhythm.offset + n as f64 * beat - at;
            if t >= dur {
                break;
            }
            beats.push(round(t));
            if n.rem_euclid(4) == 0 {
                bars.push(round(t));
            }
        }
    }
    let cues: Map<String, Value> = (doc.cues.iter().flatten())
        .map(|cue| (cue.name.clone(), json!(round(cue.time - at))))
        .collect();
    let _ = writeln!(
        js,
        "let beats, bars, cues;\nconst __marks = () => {{ beats = {}; bars = {}; cues = {}; }};",
        json!(beats),
        json!(bars),
        json!(cues)
    );
    if let Some(seen) = picture {
        let flat: Vec<f64> = (seen.iter().flatten())
            .map(|v| (f64::from(*v) * 1e4).round() / 1e4)
            .collect();
        let _ = writeln!(
            js,
            "const __seen = new Float32Array({}), __frames = {};\n\
             const pic = (t) => {{ const p = clamp(t * {WATCH_FPS}, 0, __frames - 1), i = floor(p), j = min(i + 1, __frames - 1), f = p - i, v = (k) => mix(__seen[i * 5 + k], __seen[j * 5 + k], f); return {{ light: v(0), motion: v(1), x: v(2), y: v(3), warm: v(4) }}; }};",
            json!(flat),
            seen.len()
        );
    }
    // Given as arguments, so a param may be called what the kit calls something of its own.
    let given: Vec<String> =
        (tapes.keys().cloned())
            .chain(
                params
                    .iter()
                    .map(|(name, value)| format!("{name} = {value}")),
            )
            .chain(lists.iter().map(|(name, rows)| {
                format!("{name} = {}, {name}_at = __path({name})", json!(rows))
            }))
            .collect();
    let _ = writeln!(js, "function __code({}) {{", given.join(", "));
    let names: Vec<&String> = tapes.keys().collect();
    let first_line = js.lines().count() + 1;
    let _ = write!(
        js,
        "{code}\n;return {{ sound: typeof sound === \"function\" ? sound : null, sample: typeof sample === \"function\" ? sample : null }};\n}}\n\
         const __names = {};\n{RUN}",
        json!(names)
    );
    (js, first_line)
}

/// Runs the code and draws its samples: a first row that holds the peak, and the peak before any
/// `modes` was turned down, then left and right in turn, one 24-bit number per pixel.
///
/// The code runs again when a `modes` has to change: once for each that names its level, and, when
/// the sound goes over 1, with those that rang above their blow turned down, only as far as needed.
const RUN: &str = r#"
function __path(rows) {
  const sorted = rows.slice().sort((a, b) => a[0] - b[0]), last = sorted.length - 1;
  return (t) => {
    let low = 0, high = last;
    while (low < high) { const mid = (low + high + 1) >> 1; if (sorted[mid][0] <= t) low = mid; else high = mid - 1; }
    const a = sorted[low];
    if (low === last || t <= a[0]) return a;
    const b = sorted[low + 1], f = (t - a[0]) / (b[0] - a[0]);
    return a.map((v, i) => v + ((b[i] ?? 0) - v) * f);
  };
}
function __tape(bytes) {
  const pcm = new Int16Array(bytes), n = pcm.length >> 1, L = new Float32Array(n), R = new Float32Array(n);
  for (let i = 0; i < n; i += 1) { L[i] = pcm[i * 2] / 32768; R[i] = pcm[i * 2 + 1] / 32768; }
  return tape(L, R);
}
export default function setup(layer) {
  const g = layer.canvas.getContext("2d", { willReadFrequently: true });
  return () => {
    const { width, height } = layer.canvas, n = Math.round(DUR * SR);
    const L = new Float32Array(n), R = new Float32Array(n);
    const play = (turn) => { try {
      // Everything the code is given is made again: it may use its marks and recordings up.
      __rings = []; __turn = turn; L.fill(0); R.fill(0); __marks();
      const made = __code(...__names.map((name) => __tape(layer.models[name])));
      if (made.sound) made.sound(L, R);
      else if (made.sample) {
        for (let i = 0; i < n; i += 1) {
          const v = made.sample(i / SR);
          if (typeof v === "number") { L[i] = v; R[i] = v; } else { L[i] = v[0]; R[i] = v[1]; }
        }
      } else throw new Error("the code defines neither sample(t) nor sound(L, R)");
    } catch (error) {
      if (error && error.line) error.message += ` [line ${error.line}]`;
      throw error;
    }
    let top = 0;
    for (let i = 0; i < n; i += 1) {
      if (!(Number.isFinite(L[i]) && Number.isFinite(R[i]))) throw new Error(`the sound is not a number from ${(i / SR).toFixed(3)} s on (a filter that blew up, or a division by 0)`);
      top = Math.max(top, Math.abs(L[i]), Math.abs(R[i]));
    }
    return top; };
    let top = play([]);
    const said = __rings.map((ring) => ring.level > 0 && ring.top > 0 ? ring.level / ring.top : 1);
    if (said.some((turn) => turn !== 1)) top = play(said);
    const rang = top;
    if (top > 1) {
      // How far each could come down: to its blow times its loudest amount.
      const down = __rings.map((ring, i) => ring.level > 0 ? said[i] : Math.min(1, ring.fed * ring.most / ring.top || 1));
      if (down.some((turn, i) => turn < said[i])) {
        const least = play(down);
        top = least;
        if (least < 1) {
          const back = (1 - least) / (rang - least);
          top = play(down.map((turn, i) => turn + (said[i] - turn) * back));
        }
      }
    }
    const fit = top > 1 ? 1 / top : 1, end = Math.min(240, n);
    for (let i = 0; i < end; i += 1) { L[n - 1 - i] *= i / end; R[n - 1 - i] *= i / end; }
    const image = new ImageData(width, height), d = image.data;
    const put = (p, v) => { d[p * 4] = v >> 16; d[p * 4 + 1] = (v >> 8) & 255; d[p * 4 + 2] = v & 255; };
    for (let p = 3; p < d.length; p += 4) d[p] = 255;
    put(0, Math.min(Math.round(top * 1000), 16777215));
    put(1, Math.min(Math.round(rang * 1000), 16777215));
    for (let i = 0; i < n; i += 1) {
      put(width + i * 2, Math.round((L[i] * fit + 1) * 8388607));
      put(width + i * 2 + 1, Math.round((R[i] * fit + 1) * 8388607));
    }
    g.putImageData(image, 0, 0);
  };
}
"#;

/// What the code made.
struct Made {
    /// Left and right in turn, as 24-bit whole numbers.
    samples: Vec<i32>,
    /// The code's own peak: over 1, all of it was turned down to fit.
    loudest: f64,
    /// The peak before any `modes` was turned down.
    rang: f64,
}

/// What was turned down to fit under 1, where the loud part is and how quiet the rest is now.
fn turned_down(made: &Made, at: f64) -> Option<String> {
    let rings = made.rang > made.loudest + 0.01;
    if made.loudest <= 1.01 && !rings {
        return None;
    }
    // The loudest sample of each 50 ms.
    let step = RATE as usize / 20 * 2;
    let peaks: Vec<f64> = (made.samples.chunks(step))
        .map(|part| part.iter().map(|v| v.unsigned_abs()).max().unwrap_or(0))
        .map(|top| f64::from(top) / 8_388_607.0)
        .collect();
    let top = peaks.iter().copied().fold(0.0, f64::max);
    let loud = |i: &usize| peaks[*i] > top / 2.0;
    let most = (0..peaks.len()).find(|i| peaks[*i] >= top)?;
    let from = (0..most).rev().take_while(loud).last().unwrap_or(most);
    let to = (most..peaks.len()).take_while(loud).last().unwrap_or(most) + 1;
    let mut rest: Vec<f64> = (0..peaks.len())
        .filter(|i| !loud(i) && peaks[*i] > 0.0005)
        .map(|i| peaks[i])
        .collect();
    rest.sort_by(f64::total_cmp);
    let place = format!(
        "{} to {} s",
        round(at + from as f64 / 20.0),
        round(at + to as f64 / 20.0)
    );
    let rest = (rest.get(rest.len() / 2)).map_or(String::new(), |level| {
        format!("; the rest peaks near {level:.3}")
    });
    Some(if made.loudest > 1.01 {
        format!(
            "it peaked at {:.2}, so all of it was turned down to fit under 1. The loud part is {place}{rest}",
            made.loudest
        )
    } else {
        format!(
            "modes rang up to {:.2}, so only they were turned down to fit under 1 (modes(list, level) sets their peak). The loud part is {place}{rest}",
            made.rang
        )
    })
}

fn run(
    script: String,
    first_line: usize,
    count: usize,
    models: Vec<(String, Vec<u8>)>,
) -> Result<Made, String> {
    let rows = 1 + (count * 2).div_ceil(ROW);
    let drawn =
        crate::script_frames::draw_once(script, (ROW as u32, rows as u32), models, LIMIT_MS)
            .map_err(|said| plain(&said, first_line))?;
    let value = |p: &[u8; 4]| (i32::from(p[0]) << 16) | (i32::from(p[1]) << 8) | i32::from(p[2]);
    let pixels = drawn.rgba.as_chunks::<4>().0;
    let [loudest, rang] = [0, 1].map(|p| f64::from(value(&pixels[p])) / 1000.0);
    if loudest < 0.001 {
        return Err("The code ran and the sound is silent.".into());
    }
    let samples = (pixels[ROW..].iter().take(count * 2))
        .map(|p| value(p) - 8_388_607)
        .collect();
    Ok(Made {
        samples,
        loudest,
        rang,
    })
}

/// The sandbox's words with the agent's own line numbers.
fn plain(said: &str, first_line: usize) -> String {
    let said = (said.trim_end_matches(" (draw)").trim_end_matches(" (load)"))
        .trim_end_matches(" at 0.00 s");
    let mut text = match said.rsplit_once(" [line ") {
        Some((words, line)) => {
            let line: usize = line.trim_end_matches(']').parse().unwrap_or(0);
            if line >= first_line {
                format!("{words} (line {} of the code)", line + 1 - first_line)
            } else {
                format!("{words} (in kino's kit, from a value the code gave it)")
            }
        }
        None => said.to_string(),
    };
    if text == "script mount" {
        text = format!(
            "the recordings were not loaded after {} s. Take only the parts you use, with from and to",
            LIMIT_MS / 1000
        );
    }
    if text.contains("did not") || text.contains("timed out") || text.contains("too long") {
        text.push_str(
            ". Do less per sample: make filters, modes and rooms once, outside sample(t).",
        );
    }
    format!("make_sound: {text}")
}

// ------------------------------------------------------------- the file and what it sounds like

async fn save(
    svc: &AgentService,
    doc: &Document,
    name: &str,
    key: &str,
    samples: &[i32],
) -> Result<MediaRecord, String> {
    let bytes = samples.len() as u32 * 3;
    let mut wav = Vec::with_capacity(44 + bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x02\0");
    wav.extend_from_slice(&RATE.to_le_bytes());
    wav.extend_from_slice(&(RATE * 6).to_le_bytes());
    wav.extend_from_slice(b"\x06\0\x18\0data");
    wav.extend_from_slice(&bytes.to_le_bytes());
    for sample in samples {
        wav.extend_from_slice(&sample.to_le_bytes()[..3]);
    }
    let folder = std::env::temp_dir().join(format!("kino-made-{}", uuid::Uuid::new_v4()));
    let file = folder.join("sound.wav");
    std::fs::create_dir_all(&folder)
        .and_then(|()| std::fs::write(&file, wav))
        .map_err(|e| format!("The sound could not be written: {e}"))?;
    let mut fields = Map::new();
    fields.insert("soundKey".into(), json!(key));
    fields.insert(
        "credit".into(),
        json!({ "source": "kino", "id": format!("made:{key}"), "title": name, "creator": "kino",
            "page": "", "license": "made in this project",
            "line": format!("\"{name}\" made in kino from code") }),
    );
    let made = Box::pin(crate::media_import::import_media_file_with(
        svc.media(),
        &file,
        Some(&format!("{name}.wav")),
        Some(doc.id.clone()),
        fields,
    ))
    .await;
    let _ = std::fs::remove_dir_all(&folder);
    let record = made.map_err(|e| e.to_string())?.record;
    svc.emit_event(json!({ "type": "media_imported", "projectId": doc.id, "media": &record }));
    Ok(record)
}

/// What an agent that cannot listen needs to know: its level, what it resembles, when it hits,
/// and how loud and how bright it is along the way.
async fn heard(svc: &AgentService, file: PathBuf, at: f64, dur: f64, first: bool) -> String {
    use crate::local_models::{NotYet, ready};
    use crate::sound_heard::{EAR, nearest_sounds};
    let config = svc.config();
    let ear = ready(&EAR, config).await;
    // Its names and its course are found at the same time, each once per file.
    let (data_dir, sound) = (config.data_dir.clone(), file.clone());
    let measured = tokio::task::spawn_blocking(move || {
        crate::sound_heard::once(&data_dir, &sound, &format!("course {at}"), || {
            let samples = crate::audio_measure::decode_mono_at(&sound, 24_000).ok()?;
            Some(course(&samples, at))
        })
    });
    let labels = match ear {
        Ok(()) => nearest_sounds(&config.data_dir, &file).await,
        _ => None,
    };
    let mut parts = vec![format!("{} s at {} s", round(dur), round(at))];
    let stretches: Vec<&Value> = (labels.as_ref().and_then(Value::as_array).into_iter())
        .flatten()
        .collect();
    let clap: Vec<String> = (stretches.iter())
        .map(|one| {
            let near = names_of(&one[2]);
            if stretches.len() == 1 && dur <= crate::sound_heard::HEARD_MAX_SECONDS {
                return near;
            }
            let time = |v: &Value| ((at + v.as_f64().unwrap_or(0.0)) * 10.0).round() / 10.0;
            format!("{}-{} s {near}", time(&one[0]), time(&one[1]))
        })
        .collect();
    if !clap.is_empty() {
        parts.push(format!("nearest sounds: {}", clap.join("; ")));
    }
    match ear {
        Ok(()) if clap.is_empty() => parts.push(
            "no nearest sounds: the sound model did not run. Send this same make_sound again".into(),
        ),
        Err(NotYet::Fetching(mb)) => parts.push(format!(
            "nearest sounds: fetching the sound model ({mb} MB, once). Send this same make_sound again in a minute and this line names them"
        )),
        Err(NotYet::Off(why)) if first => parts.push(format!("no nearest sounds: {why}")),
        Err(NotYet::Failed(why)) => parts.push(format!("no nearest sounds: {why}")),
        _ => {}
    }
    if let Ok(Some(course)) = measured.await {
        parts.push(course);
    }
    parts.join(" | ")
}

/// The names a sound is nearest to, with how near (1 is the same); under `NAME_LEAST` a name is a
/// guess that says nothing, so it is told as one.
fn names_of(labels: &Value) -> String {
    const NAME_LEAST: f64 = 0.2;
    let all: Vec<(&str, f64)> = (labels.as_array().into_iter().flatten())
        .filter_map(|pair| Some((pair[0].as_str()?, pair[1].as_f64()?)))
        .collect();
    let near: Vec<String> = (all.iter())
        .filter(|(_, score)| *score >= NAME_LEAST)
        .map(|(name, score)| format!("{name} {score}"))
        .collect();
    match all.first() {
        Some((name, score)) if near.is_empty() => {
            format!("none is close (the first is {name} {score})")
        }
        _ => near.join(", "),
    }
}

/// What `pic(t)` gave the code, so a sound that stays silent can be told from a still picture.
fn shown(picture: &[Seen], at: f64) -> String {
    let part = picture.len().div_ceil(8).max(1);
    let along: Vec<String> = (picture.chunks(part).enumerate())
        .map(|(i, seen)| {
            let of = |k: usize| seen.iter().map(|s| s[k]).sum::<f32>() / seen.len() as f32;
            let from = round(at + (i * part) as f64 / WATCH_FPS);
            format!("{from}: {:.2} {:.2}", of(1), of(0))
        })
        .collect();
    format!("pic motion and light: {}", along.join(", "))
}

/// Where a new sound starts, as (10 ms tick, how hard it hits): by what rises in the spectrum, so
/// a drum is found while the one before it still rings.
pub(crate) fn sharp_starts(samples: &[f32], hz: usize) -> Vec<(usize, f32)> {
    use kino_audio_plan::beats::{find_onsets, onset_strength, weigh_onsets};
    // Silence before it, so a hit on the first sample is a rise too.
    let lead = hz / 5;
    let mut led = vec![0.0; lead];
    led.extend_from_slice(samples);
    let rate = hz as f64;
    let found = find_onsets(&led, rate, &onset_strength(&led, rate));
    let ticks = samples.len().div_ceil(hz / 100);
    let mut hits: Vec<(usize, f32)> = Vec::new();
    for onset in weigh_onsets(&led, rate, &found) {
        let weight = onset.weight.unwrap_or(0.0) as f32;
        let tick = ((onset.time - lead as f64 / rate) * 100.0).round().max(0.0) as usize;
        if weight >= 0.2 && tick < ticks && hits.last().is_none_or(|(last, _)| tick > last + 8) {
            hits.push((tick, weight));
        }
    }
    hits
}

fn course(samples: &[f32], at: f64) -> String {
    const HZ: usize = 24_000;
    const TICK: usize = HZ / 100;
    let db = |part: &[f32]| {
        let power = part.iter().map(|v| v * v).sum::<f32>() / part.len().max(1) as f32;
        (10.0 * power.max(1e-9).log10()).max(-90.0)
    };
    let levels: Vec<f32> = samples.chunks(TICK).map(db).collect();
    let top = levels.iter().copied().fold(-90.0, f32::max);
    let mut hits = sharp_starts(samples, HZ);
    // The quiet ones (a tail, a hat under the drums) are left out.
    hits.retain(|(i, _)| {
        levels[*i..levels.len().min(*i + 4)]
            .iter()
            .any(|l| *l > top - 24.0)
    });
    let many = hits.len();
    hits.sort_by(|a, b| b.1.total_cmp(&a.1));
    hits.truncate(12);
    hits.sort_by_key(|(i, _)| *i);
    let when: Vec<String> = (hits.iter())
        .map(|(i, _)| round(at + *i as f64 / 100.0).to_string())
        .collect();
    let mut out = if when.is_empty() {
        "no sharp starts".to_string()
    } else if many > when.len() {
        format!("{many} sharp starts, the loudest at {} s", when.join(", "))
    } else {
        format!("sharp starts at {} s", when.join(", "))
    };
    let part = (samples.len().div_ceil(8)).max(TICK);
    let along: Vec<String> = (samples.chunks(part).enumerate())
        .map(|(i, part_of)| {
            let from = round(at + (i * part) as f64 / HZ as f64);
            let level = db(part_of).round();
            let bright = kino_audio_plan::sfx::sound_features(part_of, HZ as f64)
                .map_or(String::new(), |f| format!(" {} Hz", f.centroid));
            format!("{from}: {level} dB{bright}")
        })
        .collect();
    let _ = write!(out, " | level and brightness: {}", along.join(", "));
    out
}

// ------------------------------------------------------------- small helpers

async fn seconds_of(
    at: &Value,
    svc: &AgentService,
    doc: &Document,
    scene: &Scene,
    fonts: Option<&FontRegistry>,
) -> Result<f64, String> {
    if let Some(seconds) = crate::translate::time_from_text(at).or(at.as_f64()) {
        return Ok(seconds);
    }
    let state = (svc.agent_state().read(&doc.id).await).map_err(|e| e.to_string())?;
    let codes = assign_codes(&state.codes, doc, &Default::default());
    let resolver = RefResolver::new(doc, &codes);
    crate::times::resolve_at(
        at,
        &crate::times::TimeLookup {
            doc,
            scene,
            fonts: fonts.ok_or("make_sound needs the project's fonts.")?,
            resolver: &resolver,
            skip: Default::default(),
        },
    )
}

fn text(op: &Value, key: &str) -> Option<String> {
    op.get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|t| !t.is_empty())
}

fn round(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

fn is_word(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && (name.chars()).all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn made(code: &str, params: Value, picture: Option<&[Seen]>) -> Result<Vec<i32>, String> {
        played(code, params, picture).map(|made| made.samples)
    }

    fn played(code: &str, params: Value, picture: Option<&[Seen]>) -> Result<Made, String> {
        let doc = kino_schema::create_document();
        let params = params.as_object().cloned().unwrap_or_default();
        let tapes = BTreeMap::from([(
            "bell".to_string(),
            Tape {
                pcm: (0..4800_i32)
                    .flat_map(|n| [n as i16, -(n as i16) / 2])
                    .flat_map(i16::to_le_bytes)
                    .collect(),
            },
        )]);
        let lists = BTreeMap::from([("bites".to_string(), vec![vec![0.0, 0.25], vec![0.1, 0.75]])]);
        let models = vec![("bell".to_string(), tapes["bell"].pcm.clone())];
        let (js, line) = script(&doc, code, &params, &tapes, &lists, picture, (0.0, 0.1));
        run(js, line, 4800, models)
    }

    #[test]
    fn a_name_that_is_not_close_is_told_as_a_guess() {
        let near = json!([["wood knock", 0.43], ["UI click", 0.2], ["riser", 0.19]]);
        assert_eq!(names_of(&near), "wood knock 0.43, UI click 0.2");
        let far = json!([["laser zap", 0.18], ["riser", 0.16]]);
        assert_eq!(
            names_of(&far),
            "none is close (the first is laser zap 0.18)"
        );
        assert_eq!(names_of(&json!([])), "");
    }

    #[test]
    fn a_ringing_body_that_goes_over_one_comes_down_alone_or_to_the_level_it_names() {
        if kino_platform::WkWebViewScriptHost::discover_binary(None).is_none() {
            eprintln!("skipped: this build has no kino-script-host");
            return;
        }
        // A quiet tone, and from 0.05 to 0.08 s a blow on the body's own pitch, which builds up.
        let code = |body: &str, tone: f64, blow: f64| {
            format!(
                "const b = {body}, o = osc(), p = osc();
                 function sample(t) {{ return o(200) * {tone} + b(t > 0.05 && t < 0.08 ? p(900) * {blow} : 0); }}"
            )
        };
        let play = |body: &str, tone: f64, blow: f64| {
            played(&code(body, tone, blow), json!({}), None).expect("a sound")
        };
        let peak = |samples: &[i32]| {
            let top = samples.iter().map(|v| v.unsigned_abs()).max().unwrap_or(0);
            f64::from(top) / 8_388_607.0
        };
        let body = "modes([[900, 0.5, 1]])";
        let made = play(body, 0.1, 0.5);
        assert!(made.rang > 5.0, "{}", made.rang);
        assert!((peak(&made.samples) - 1.0).abs() < 0.02);
        assert!((peak(&made.samples[..4000]) - 0.1).abs() < 0.001);
        let said = turned_down(&made, 2.0).expect("said");
        assert!(
            said.contains("modes rang up to") && said.contains("the rest peaks near 0.100"),
            "{said}"
        );
        // Under 1 nothing changes, and a level is kept whatever feeds the body.
        let quiet = play(body, 0.1, 0.001);
        assert_eq!(
            (quiet.rang, turned_down(&quiet, 0.0)),
            (quiet.loudest, None)
        );
        for blow in [0.01, 3.0] {
            let made = play("modes([[900, 0.5, 1]], 0.4)", 0.0, blow);
            assert!((peak(&made.samples) - 0.4).abs() < 0.01, "{blow}");
        }
        // Code that uses its marks up finds them whole when it runs again.
        let marks = "beats.push(0); const b = modes([[900, 0.5, 1]], 0.4);
            function sample(t) { b(t < 0.01 ? 1 : 0); return beats.length * 0.1; }";
        let made = played(marks, json!({}), None).expect("a sound");
        assert!((peak(&made.samples) - 0.1).abs() < 0.001);
        // Loud for another reason: all of it comes down, and the receipt says where it was loud.
        let all = played(
            "function sample(t) { return sin(t * 9000) * (t < 0.05 ? 4 : 0.2); }",
            json!({}),
            None,
        );
        let said = turned_down(&all.expect("a sound"), 1.0).expect("said");
        assert!(
            said.contains("The loud part is 1 to 1.05 s; the rest peaks near 0.050"),
            "{said}"
        );
    }

    #[test]
    fn every_drum_hit_is_a_sharp_start_while_the_last_one_still_rings() {
        // Kicks and snares every 0.5 s for 4 s over a long ringing tail.
        let mut noise = 1_u32;
        let samples: Vec<f32> = (0..96_000)
            .map(|n| {
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let white = (noise >> 8) as f32 / 8_388_608.0 - 1.0;
                let (beat, t) = (n / 12_000, (n % 12_000) as f32 / 24_000.0);
                let body = (t * 55.0 * std::f32::consts::TAU).sin();
                let drum = if beat % 2 == 0 {
                    body * (-t * 6.0).exp() * 0.8 + white * (-t * 300.0).exp() * 0.4
                } else {
                    white * (-t * 14.0).exp() * 0.6
                };
                drum + white * 0.12 * (-t * 1.5).exp()
            })
            .collect();
        let found: Vec<usize> = sharp_starts(&samples, 24_000).iter().map(|h| h.0).collect();
        assert_eq!(found.len(), 8, "{found:?}");
        for (beat, tick) in found.iter().enumerate() {
            assert!(tick.abs_diff(beat * 50) <= 2, "{found:?}");
        }
    }

    #[test]
    fn code_makes_the_samples_it_says_and_its_mistakes_name_the_line() {
        if kino_platform::WkWebViewScriptHost::discover_binary(None).is_none() {
            eprintln!("skipped: this build has no kino-script-host");
            return;
        }
        // Every sample comes back to 24 bits, left and right apart, from a param and an input.
        let ramp = "function sample(t) { return [t * 5 * note, -bell.left(t)]; }";
        let samples = made(ramp, json!({ "note": 2 }), None).expect("a ramp");
        for n in [10_usize, 1000, 4000] {
            let left = f64::from(samples[n * 2]) / 8_388_607.0;
            let right = f64::from(samples[n * 2 + 1]) / 8_388_607.0;
            assert!((left - n as f64 / 4800.0).abs() < 1e-6, "{n}: {left}");
            assert!((right + n as f64 / 32768.0).abs() < 1e-6, "{n}: {right}");
        }
        // A list by row, and as a path over time.
        let listed = "function sample(t) { return [bites[1][1], bites_at(t)[1]]; }";
        let samples = made(listed, json!({}), None).expect("a list");
        let (row, path) = (samples[4800], samples[4801]);
        assert!((f64::from(row) / 8_388_607.0 - 0.75).abs() < 1e-6, "{row}");
        assert!((f64::from(path) / 8_388_607.0 - 0.5).abs() < 1e-6, "{path}");
        // The picture drives the sound: silent while nothing moves, then as loud as the motion.
        let seen = [[0.0; 5], [0.0; 5], [0.0; 5], [0.0, 0.8, 0.5, 0.5, 0.0]];
        let samples = made(
            "function sample(t) { return pic(t).motion; }",
            json!({}),
            Some(&seen),
        )
        .expect("motion");
        assert_eq!(samples[2000], 0);
        assert!(samples[2 * 4000] > 2_000_000, "{}", samples[8000]);

        let wrong = made(
            "const a = 1;\nfunction sample(t) {\n  return missing(t);\n}",
            json!({}),
            None,
        );
        let said = wrong.expect_err("an unknown function");
        assert!(
            said.contains("missing") && said.contains("line 3 of the code"),
            "{said}"
        );
        let blown = made(
            "function sample(t) { return t > 0.05 ? 0 / 0 : 0.1; }",
            json!({}),
            None,
        );
        assert!(blown.expect_err("not a number").contains("from 0.050 s on"));
        // A list of the wrong shape is named, not called silence.
        for list in [
            "[[[190, 0.12, 1], [415, 0.07, 0.6]]]",
            "[190, 0.12, 1]",
            "190",
        ] {
            let code = format!("const b = modes({list}); function sample(t) {{ return b(1); }}");
            let said = made(&code, json!({}), None).expect_err("a wrong list");
            assert!(
                said.contains("modes wants [[hz, seconds, amount], ...]"),
                "{said}"
            );
        }
        let guide = concat!(
            include_str!("../../../skills/kino/references/sound-code.md"),
            include_str!("../../../skills/kino/references/data-lists.md")
        );
        let examples: Vec<&str> = (guide.split("```js\n").skip(1))
            .filter_map(|rest| rest.split("```").next())
            .collect();
        assert_eq!(examples.len(), 5);
        for code in examples {
            if let Err(e) = made(code, json!({ "push": 2 }), Some(&seen)) {
                panic!("{e}\n{code}");
            }
        }
        let silent = made("function sample(t) { return 0; }", json!({}), None);
        assert!(silent.expect_err("silence").contains("silent"));
    }
    #[test]
    fn a_sound_named_like_another_layer_gets_a_free_name() {
        let mut scene = kino_schema::create_scene_with_id("s1");
        let layer = |kind, id: &str, name: &str| {
            let mut layer = kino_schema::create_layer_with_id(kind, id);
            layer.name = name.into();
            layer
        };
        scene.layers.push(layer(LayerType::Text, "t", "ring"));
        let named = |scene: &Scene| {
            let (old, name) = sound_named(scene, "ring");
            (old.map(|l| l.id.clone()), name)
        };
        assert_eq!(named(&scene), (None, "ring sound".to_string()));
        // The same call again changes that sound.
        scene
            .layers
            .push(layer(LayerType::Audio, "a", "ring sound"));
        assert_eq!(
            named(&scene),
            (Some("a".to_string()), "ring sound".to_string())
        );
    }

    #[tokio::test]
    async fn make_sound_puts_a_sound_in_the_scene_and_the_same_name_changes_it() {
        use crate::{CallerContext, ServiceConfig, ToolVerb};
        if kino_platform::WkWebViewScriptHost::discover_binary(None).is_none() {
            eprintln!("skipped: this build has no kino-script-host");
            return;
        }
        let dir = std::env::temp_dir().join(format!("kino-made-{}", uuid::Uuid::new_v4()));
        let mut config = ServiceConfig::new(&dir);
        config.no_outside = true;
        let svc = AgentService::open(config).expect("svc");
        let project = (svc
            .store()
            .create_project(kino_schema::create_document(), None)
            .await)
            .expect("project")
            .document
            .id;
        let edit = async |op: Value| {
            let input = json!({ "project": project, "ops": [op] });
            let made = svc
                .call(ToolVerb::Edit, input, CallerContext::for_channel("test"))
                .await;
            let made = made.expect("edit");
            assert!(made.ok, "{}", made.text);
            let saved = svc
                .store()
                .get_project_readonly(&project)
                .await
                .expect("read");
            let layers = saved.expect("saved").document.scenes[0].layers.clone();
            let said = format!("{}\nnext: {}", made.text, made.next.unwrap_or_default());
            (said, layers)
        };
        let code = "const o = osc(); function sample(t) { return o(high) * hit(t, 0, 0.01, 0.2); }";
        let (said, layers) = edit(json!({ "op": "make_sound", "name": "ping", "at": 0.5,
            "dur": 0.4, "params": { "high": 440 }, "code": code }))
        .await;
        assert!(said.contains("sound \"ping\""), "{said}");
        assert!(said.contains("next: look {\"mode\":\"audio\"}"), "{said}");
        assert_eq!(layers.len(), 1);
        let first = &layers[0];
        assert_eq!((first.media_start, first.media_duration), (0.5, 0.4));

        // The sound is drawn at its place, with the frames over it.
        let look = json!({ "project": project, "mode": "audio", "to": 2 });
        let caller = CallerContext::for_channel("test");
        let drawn = (svc.call(ToolVerb::Look, look, caller).await).expect("look");
        assert!(drawn.text.contains("1 sharp starts: 0.5"), "{}", drawn.text);
        assert!(drawn.data["images"][0]["data"].is_string());

        // The code and the place stay; the file is a new one.
        let (_, layers) =
            edit(json!({ "op": "make_sound", "name": "ping", "params": { "high": 880 } })).await;
        assert_eq!((layers.len(), &layers[0].id), (1, &first.id));
        assert_eq!(layers[0].media_start, 0.5);
        assert_ne!(layers[0].src, first.src);
        // A volume move written for the sound before it stays, and the answer says so.
        let dip = json!({ "name": "Peak down", "kind": "custom", "start": 0.6, "duration": 0.1,
            "from": { "volume": 1 }, "to": { "volume": 0.5 } });
        edit(json!({ "op": "add_animation", "layer": "ping", "animation": dip })).await;
        let (said, _) =
            edit(json!({ "op": "make_sound", "name": "ping", "params": { "high": 660 } })).await;
        assert!(said.contains("\"Peak down\" at 0.6 s"), "{said}");

        // Rows written in the call are kept as a list; new rows make the sound again.
        let clicks = "function sample(t) { return bites.reduce((s, [at]) => s + hit(AT + t, at, 0.001, 0.05), 0) * 0.5; }";
        let (_, layers) = edit(
            json!({ "op": "make_sound", "name": "clicks", "at": 1, "dur": 1,
            "data": { "bites": [[1.2, 300], [1.6, 420]] }, "code": clicks }),
        )
        .await;
        let was = layers
            .iter()
            .find(|l| l.name == "clicks")
            .expect("clicks")
            .clone();
        let (said, layers) =
            edit(json!({ "op": "set_data", "name": "bites", "rows": [[1.4, 300]] })).await;
        assert!(said.contains("sound \"clicks\""), "{said}");
        let now = layers.iter().find(|l| l.name == "clicks").expect("clicks");
        assert_ne!(now.src, was.src);
        let (said, _) =
            edit(json!({ "op": "set_cues", "cues": [{ "name": "a", "time": 1 }] })).await;
        assert!(!said.contains("sound \"clicks\""), "made once: {said}");
        // A dry run runs the code: it says what was heard and saves nothing, or names the mistake.
        for (code, ok, says) in [
            (code, true, "sound \"dry\": "),
            (
                "function sample(t) { return missing(t); }",
                false,
                "missing",
            ),
        ] {
            let op = json!({ "op": "make_sound", "name": "dry", "dur": 0.3,
                "params": { "high": 440 }, "code": code });
            let input = json!({ "project": project, "dryRun": true, "ops": [op] });
            let caller = CallerContext::for_channel("test");
            let said = (svc.call(ToolVerb::Edit, input, caller).await).expect("dry run");
            assert!(said.ok == ok && said.text.contains(says), "{}", said.text);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
