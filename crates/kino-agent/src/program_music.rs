//! The music programs and `behavior.audio` follow: a scene's files as [`MusicCurves`], mixed into
//! one [`SceneMusic`] with its beats, and what an edit's receipt says when there is nothing to
//! hear.

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::SystemTime;

use kino_audio::dsp::sounding_layers;
use kino_audio::music::{
    Beat, MusicCurves, SceneMusic, file_times_in_scene, number_beats, steady_beats,
};
use kino_audio_plan::beats::{SongSection, downbeat_phase};
use kino_ops::{SoundLevelData, layers_followed_by_ear, programs_that_listen};
use kino_schema::{CueKind, Document, Layer, LayerType, Scene};
use kino_store::{MediaLibrary, is_valid_media_id, parse_media_source};
use lru::LruCache;
use serde_json::Value;

use crate::AgentService;
use crate::audio_measure::{measure_with, music_of};
use crate::timeline_ops::{music_beats, saved_song_shape};

/// A file as it was when it was measured.
type FileKey = (PathBuf, u64, Option<SystemTime>);

/// Curves kept in memory, oldest use dropped first: about 0.6 MB for ten minutes of sound.
static CURVES: LazyLock<Mutex<LruCache<FileKey, Arc<MusicCurves>>>> =
    LazyLock::new(|| Mutex::new(LruCache::new(NonZeroUsize::new(8).expect("not zero"))));

/// What can be heard in a file: from memory, from its side file, or measured now.
fn curves_of(file: &Path) -> Result<Arc<MusicCurves>, String> {
    let facts = std::fs::metadata(file).map_err(|_| "its file is missing.".to_string())?;
    let key = (file.to_path_buf(), facts.len(), facts.modified().ok());
    let kept = || CURVES.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(known) = kept().get(&key) {
        return Ok(known.clone());
    }
    let curves = Arc::new(music_of(file)?);
    kept().put(key, curves.clone());
    Ok(curves)
}

fn file_of(library: &MediaLibrary, src: &str) -> Result<PathBuf, String> {
    parse_media_source(src)
        .filter(|media| is_valid_media_id(&media.id))
        .map(|media| library.media_path(&media.id))
        .filter(|file| file.is_file())
        .ok_or_else(|| "its sound is not in kino's media library.".to_string())
}

/// What `scene` plays, with its beats, and what could not be heard (one plain sentence each).
pub(crate) fn scene_music(
    library: &MediaLibrary,
    doc: &Document,
    scene: &Scene,
) -> (SceneMusic, Vec<String>) {
    let mut problems = Vec::new();
    let mut files: HashMap<&str, Arc<MusicCurves>> = HashMap::new();
    for (layer, ranges) in sounding_layers(scene) {
        let heard = match files.get(layer.src.as_str()) {
            Some(known) => Ok(known.clone()),
            None => file_of(library, &layer.src).and_then(|file| curves_of(&file)),
        };
        match heard {
            Ok(curves) => {
                let past = |time: f64| kino_anim::media_sound_time(layer, time) > curves.seconds;
                if !curves.whole && ranges.iter().any(|r| past(r.start) || past(r.end)) {
                    problems.push(format!(
                        "\"{}\": programs hear the first hour of a file only, and it plays later than that.",
                        layer.name
                    ));
                }
                files.insert(&layer.src, curves);
            }
            Err(reason) => problems.push(format!(
                "\"{}\": programs cannot hear it: {reason}",
                layer.name
            )),
        }
    }
    let beats = scene_beats(library, doc, scene, &files);
    let music = SceneMusic::mix(scene, |layer| files.get(layer.src.as_str()).cloned(), beats);
    (music, problems)
}

/// The beats the project already has (detect_beats' cues, else its rhythm), else the ones measured
/// in the song the scene plays.
fn scene_beats(
    library: &MediaLibrary,
    doc: &Document,
    scene: &Scene,
    files: &HashMap<&str, Arc<MusicCurves>>,
) -> Vec<Beat> {
    let mut cues: Vec<_> = (doc.cues.iter().flatten())
        .filter(|cue| cue.kind == CueKind::Beat && cue.time.is_finite())
        .collect();
    if cues.len() > 1 {
        cues.sort_by(|a, b| a.time.total_cmp(&b.time));
        let is_down = |i: usize| cues[i].downbeat == Some(true);
        let first = (0..cues.len()).find(|&i| is_down(i)).unwrap_or(0);
        let mut place = (4 - first % 4) % 4;
        let placed = cues.iter().enumerate().map(|(i, cue)| {
            if is_down(i) {
                place = 0;
            }
            let at = (cue.time, place);
            place = (place + 1) % 4;
            at
        });
        return number_beats(placed.collect());
    }
    if let Some(rhythm) = &doc.rhythm {
        let beats = steady_beats(rhythm.bpm, rhythm.offset, scene.duration);
        if !beats.is_empty() {
            return beats;
        }
    }
    // The board's music first, then the sound that plays longest.
    let music = doc.board.as_ref().map(|board| board.music.as_str());
    let mut songs: Vec<(&Layer, f64)> = sounding_layers(scene)
        .into_iter()
        .filter(|(layer, _)| layer.layer_type == LayerType::Audio)
        .map(|(layer, ranges)| {
            let plays: f64 = ranges.iter().map(|r| r.end - r.start).sum();
            let first = Some(layer.id.as_str()) == music;
            (layer, if first { f64::MAX } else { plays })
        })
        .collect();
    songs.sort_by(|a, b| b.1.total_cmp(&a.1));
    songs
        .iter()
        .find_map(|(layer, _)| {
            let curves = files.get(layer.src.as_str()).filter(|c| !c.is_silent())?;
            let file = file_of(library, &layer.src).ok()?;
            let (analysis, _) = measure_with(&file, |beats| beats.bpm.is_some()).ok()?;
            music_beats(&file)?;
            let sections: Vec<SongSection> = saved_song_shape(&file)
                .and_then(|shape| serde_json::from_value(shape["sections"].clone()).ok())
                .unwrap_or_default();
            let phase = downbeat_phase(&analysis, &sections);
            let placed = file_times_in_scene(scene, &layer.src, curves, &analysis.beats)
                .into_iter()
                .map(|(time, i)| (time, (i + 4 - phase) % 4))
                .collect();
            Some(number_beats(placed)).filter(|beats| beats.len() > 1)
        })
        .unwrap_or_default()
}

/// What the programs of `doc` cannot hear.
fn deaf_programs(library: &MediaLibrary, doc: &Document) -> Vec<String> {
    let mut out = Vec::new();
    for scene in &doc.scenes {
        let programs = programs_that_listen(scene);
        if programs.is_empty() {
            continue;
        }
        let (music, problems) = scene_music(library, doc, scene);
        out.extend(problems);
        for (layer, header) in programs {
            if header.hears_sound && music.is_silent() {
                out.push(format!(
                    "The program on {layer} hears nothing: this scene has no sound, so bass, mids, treble, loud, hit and band() stay 0. Add the music as an audio layer."
                ));
            }
            if header.hears_beat && !music.has_beats() {
                out.push(format!(
                    "The program on {layer} has no beat to follow: beat and bar stay 1 and beats stays 0. Run detect_beats on the music, or set the project's rhythm {{bpm, offset}} with update_project."
                ));
            }
        }
    }
    out
}

/// What the receipt says about programs this edit left without music. Also measures the files, so
/// the next look does not wait for it.
pub(crate) async fn notes(svc: &AgentService, before: &Document, after: &Document) -> Vec<String> {
    if after
        .scenes
        .iter()
        .all(|s| programs_that_listen(s).is_empty())
    {
        return Vec::new();
    }
    let (library, before, after) = (svc.media().clone(), before.clone(), after.clone());
    tokio::task::spawn_blocking(move || {
        let mut now = deaf_programs(&library, &after);
        if !now.is_empty() {
            let known = deaf_programs(&library, &before);
            now.retain(|note| !known.contains(note));
        }
        now
    })
    .await
    .unwrap_or_default()
}

/// The layers `behavior.audio` names anywhere in an op.
fn followed_in(op: &Value, out: &mut Vec<String>) {
    match op {
        Value::Object(fields) => {
            if let Some(layer) = op.pointer("/behavior/audio/layer").and_then(Value::as_str) {
                out.push(layer.to_string());
            }
            fields.values().for_each(|value| followed_in(value, out));
        }
        Value::Array(items) => items.iter().for_each(|value| followed_in(value, out)),
        _ => {}
    }
}

/// The sound layers an op brings in itself: their id, name and src.
fn sounds_in(op: &Value, out: &mut Vec<[String; 3]>) {
    match op {
        Value::Object(fields) => {
            let text = |key: &str| fields.get(key).and_then(Value::as_str).unwrap_or_default();
            if matches!(text("type"), "audio" | "video") && !text("src").is_empty() {
                out.push(["id", "name", "src"].map(|key| text(key).to_string()));
            }
            fields.values().for_each(|value| sounds_in(value, out));
        }
        Value::Array(items) => items.iter().for_each(|value| sounds_in(value, out)),
        _ => {}
    }
}

/// Measures the sounds the `behavior.audio` links of `doc` and `ops` follow, into `levels` by
/// `src`. A sound an op asks for and kino cannot hear is an error; an older link keeps the levels
/// it has.
pub async fn measure_followed_sounds(
    svc: &AgentService,
    doc: &Document,
    ops: &[Value],
    levels: &mut HashMap<String, SoundLevelData>,
) -> Result<(), String> {
    let mut asked = Vec::new();
    ops.iter().for_each(|op| followed_in(op, &mut asked));
    let known = layers_followed_by_ear(doc);
    if asked.is_empty() && known.is_empty() {
        return Ok(());
    }
    let mut sounds: Vec<[String; 3]> = (doc.scenes.iter().flat_map(|scene| &scene.layers))
        .filter(|l| matches!(l.layer_type, LayerType::Audio | LayerType::Video))
        .filter(|l| !l.src.is_empty())
        .map(|l| [l.id.clone(), l.name.clone(), l.src.clone()])
        .collect();
    ops.iter().for_each(|op| sounds_in(op, &mut sounds));
    for [id, name, src] in sounds {
        let is_asked = asked.contains(&id) || asked.contains(&name);
        let is_known = known.contains(&id) || known.contains(&name);
        if levels.contains_key(&src) || !(is_asked || is_known) {
            continue;
        }
        let library = svc.media().clone();
        let path = src.clone();
        let measured = tokio::task::spawn_blocking(move || {
            let curves = curves_of(&file_of(&library, &path)?)?;
            if curves.is_silent() {
                return Err("it has no sound.".to_string());
            }
            Ok(curves.four_levels())
        })
        .await
        .map_err(|error| format!("measuring the sound stopped: {error}"))?;
        match measured {
            Ok((rate, [all, low, mid, high])) => {
                let data = SoundLevelData {
                    rate,
                    all,
                    low,
                    mid,
                    high,
                    hits: None,
                };
                levels.insert(src, data);
            }
            Err(reason) if is_asked => {
                return Err(format!("behavior.audio cannot follow \"{name}\": {reason}"));
            }
            Err(_) => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CallerContext, ServiceConfig, ToolResponse, ToolVerb, stage_media::StageMedia};
    use kino_render_gpu::{ExternalLayerSource, MusicFrame, RenderFrameOptions};
    use serde_json::json;
    use std::f64::consts::TAU;

    const SONG: &str = "/api/media/0123abcd-0000-4000-8000-00000000501f.wav";

    /// Eight seconds: a click every half second, and a 60 Hz tone in the last four.
    fn write_song(svc: &AgentService) {
        let rate = 22_050u32;
        let sound: Vec<f32> = (0..rate * 8)
            .map(|i| {
                let t = f64::from(i) / f64::from(rate);
                let since = t % 0.5;
                let click = (since * 3_000.0 * TAU).sin() * (-since * 120.0).exp() * 0.5;
                let tone = (t * 60.0 * TAU).sin() * if t >= 4.0 { 0.4 } else { 0.0 };
                (click + tone) as f32
            })
            .collect();
        let audio = kino_audio::StereoAudio::new(sound.clone(), sound, rate, rate, 2);
        let file = svc
            .media()
            .media_path(&parse_media_source(SONG).unwrap().id);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        kino_audio::write_wav_file(&file, &audio, kino_audio::WavSampleFormat::Pcm16).unwrap();
    }

    async fn edit(svc: &AgentService, ops: Value) -> ToolResponse {
        let caller = CallerContext::for_channel("test");
        let input = json!({ "ops": ops });
        svc.call(ToolVerb::Edit, input, caller).await.expect("edit")
    }

    async fn saved(svc: &AgentService, id: &str) -> Document {
        let project = svc.store().get_project_readonly(id).await.unwrap();
        project.unwrap().document.as_ref().clone()
    }

    #[tokio::test]
    async fn programs_and_behaviors_follow_the_song_and_a_silent_scene_says_so() {
        let _perf = crate::tests::perf_gate().read().await;
        let dir = std::env::temp_dir().join(format!("kino-music-{}", uuid::Uuid::new_v4()));
        let mut config = ServiceConfig::new(&dir);
        config.no_outside = true;
        let svc = AgentService::open(config).unwrap();
        write_song(&svc);
        let mut doc = kino_schema::create_document();
        (doc.scenes[0].width, doc.scenes[0].height) = (320.0, 180.0);
        doc.scenes[0].duration = 8.0;
        let id = svc
            .store()
            .create_project(doc, None)
            .await
            .unwrap()
            .document
            .id;
        svc.current_project().set(Some(id.clone())).unwrap();

        let code = "fn paint(uv: vec2f) -> vec4f { return vec4f(bass, hit, beat, 1.0); }";
        let made = edit(
            &svc,
            json!([
                { "op": "add_layer", "layerType": "shape", "name": "Card",
                  "properties": { "x": 0, "y": 0, "width": 320, "height": 180 } },
                { "op": "add_animation", "layer": "Card", "effect": "program", "code": code }
            ]),
        )
        .await;
        assert!(made.ok, "{}", made.text);
        assert!(
            made.text.contains("The program on Card hears nothing")
                && made.text.contains("no beat to follow"),
            "{}",
            made.text
        );

        // With the song and its beats there is nothing to say, and the numbers move.
        let sung = edit(
            &svc,
            json!([
                { "op": "add_layer", "layerType": "audio", "name": "Song",
                  "properties": { "src": SONG } },
                { "op": "detect_beats", "layer": "Song" }
            ]),
        )
        .await;
        assert!(
            sung.ok && !sung.text.contains("hears nothing"),
            "{}",
            sung.text
        );
        let doc = saved(&svc, &id).await;
        let scene = doc.scenes[0].id.clone();
        let stage = StageMedia::new(svc.media());
        let mut compositor = stage.compositor(&doc).unwrap();
        let at = |time: f64| stage.music(&scene, time).unwrap();
        assert!(at(3.4).bass < 0.1 && at(6.4).bass > 0.9);
        assert!(at(2.52).hit > 0.6 && at(2.95).hit < 0.1);
        assert!((at(3.25).beat - 0.5).abs() < 0.1, "{:?}", at(3.25));
        let options = RenderFrameOptions::default();
        let frame = compositor
            .render_frame_rgba(&doc, &scene, 6.52, &options, Some(&stage))
            .unwrap();
        let center = &frame[(90 * 320 + 160) * 4..][..3];
        let MusicFrame {
            bass, hit, beat, ..
        } = at(6.52);
        for (drawn, heard) in center.iter().zip([bass, hit, beat]) {
            assert!(
                (f32::from(*drawn) - heard * 255.0).abs() < 3.0,
                "{center:?}"
            );
        }
        assert!(stage.problems().is_empty(), "{:?}", stage.problems());

        // A behavior linked to the sound is baked from the same measurement.
        let follows = json!({ "op": "add_animation", "layer": "Card", "animation": {
            "kind": "custom", "start": 0, "duration": 8, "from": {}, "to": {},
            "behavior": { "audio": { "layer": "Song", "band": "low",
                "amount": { "scaleX": 0.1 } } } } });
        let linked = edit(&svc, json!([follows])).await;
        assert!(linked.ok, "{}", linked.text);
        let doc = serde_json::to_value(saved(&svc, &id).await).unwrap();
        let levels = (doc["scenes"][0]["layers"][0]["animations"]
            .as_array()
            .unwrap()
            .iter())
        .find_map(|a| a.pointer("/behavior/audio/levels"))
        .expect("baked levels");
        let rate = levels["rate"].as_f64().unwrap();
        let level = |t: f64| levels["values"][(t * rate) as usize].as_f64().unwrap();
        assert!(level(3.4) < 0.2 && level(6.4) > 0.9, "{levels}");

        // Turning the song down to nothing is said too.
        let off = edit(
            &svc,
            json!([{ "op": "update_layer", "layer": "Song", "properties": { "volume": 0 } }]),
        )
        .await;
        assert!(
            off.text.contains("The program on Card hears nothing"),
            "{}",
            off.text
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
