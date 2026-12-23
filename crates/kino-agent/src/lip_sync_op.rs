//! `lip_sync {layer, voice, words?, from?, to?, character?, mouth?}`: lines the mouth in a clip up
//! with a voice, using frames the clip already has. Nothing is drawn, generated or bent.
//!
//! Two routes, and the agent says which by saying what the face is:
//! - `character: true` (a drawn, animated or puppet character): each moment of the line gets the
//!   clip frame whose mouth fits, inside one shot, forward where it can with short holds and
//!   steps back. It is written as ordinary keys on `clipTime`, named "Lip sync".
//! - without it the face counts as a real person: kino only picks where in the clip to start and
//!   one steady speed. It never reorders or repeats a real person's frames.
//!
//! The request is kept on the layer (`lipSync`), so `look {mode:"motion", ref:"lips", layer}`
//! can measure the finished layer again and draw it.

use std::path::{Path, PathBuf};

use kino_anim::playback::{media_frame_state, media_playback_range, media_scene_time};
use kino_anim::{animates_clip_time, animates_speed, media_sound_time};
use kino_audio_plan::lip_sync::{
    ClipFrames, LOUD_STEP, LipScore, SpokenWord, VoiceStep, best_path, best_stretch, loud_shares,
    open_shares, path_keys, place_words, retime_facts, score, voice_steps,
};
use kino_ops::{OperationContext, apply_operations};
use kino_platform::helpers::{HelperDiscovery, HelperKind};
use kino_schema::{Document, Layer, LayerType, Scene};
use serde_json::{Value, json};

use crate::AgentService;
use crate::file_cache::{cache_key, file_stamp};
use crate::mouth_curve::{MouthCurve, MouthPlace, Stretch, measure};
use crate::numbers::round;
use crate::reach_ops::Reached;
use crate::track_op::{
    cutout_helper, label, layer_index, library_file, number_list, probe_video, scene_of,
};

pub const HELP: &str = "lip_sync {layer, voice, words?, from?, to?, character?:true, mouth?:{point:[x,y]|box:[x,y,w,h], at?, shut?, open?}}: lines the mouth in a video layer up with the words of another layer (a spoken line or a song) by choosing frames the clip already has; it never draws or bends a mouth. character:true is for a drawn, animated or puppet character: frames are retimed inside one shot with short holds and steps back, written as clipTime keys named \"Lip sync\". Without it the face is taken as a real person: kino only picks which stretch of the clip fits and plays it at one steady speed. words is the line as spoken when the transcript is wrong; from/to are scene seconds; mouth points at the mouth in % of the source frame at file second at (from under the nose to the chin), for drawn faces Vision does not find; shut and open are two file seconds where you saw it shut and wide open, for a beard or dark shading. The clip's own sound is turned off. Guide: library {topic:\"guide\", name:\"lip-sync\"}.";

/// The longest line one call syncs.
const MAX_LINE: f64 = 40.0;
/// Seconds of the clip around what it plays now that a character's frames may come from.
const AROUND: f64 = 2.0;
/// Keys one animation holds here: whole runs (two keys each) under the schema's 64.
const KEYS_EACH: usize = 62;
/// The name of the keys, so a second run replaces them.
pub(crate) const KEYS_NAME: &str = "Lip sync";
/// Under this change of the score the clip is left as it is.
const WORTH_IT: f64 = 0.03;

static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// What the op was asked, as kept on the layer.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Asked {
    pub voice: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<String>,
    pub from: f64,
    pub to: f64,
    #[serde(default)]
    pub character: bool,
    /// [x, y, w, h, at]: % of the source frame and the file second.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mouth: Option<[f64; 5]>,
    /// File seconds the agent saw the mouth shut and wide open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ends: Option<(f64, f64)>,
    /// The part of the file read for the mouth.
    pub file_from: f64,
    pub file_to: f64,
}

/// The voice as lip sync reads it, on the scene's clock.
pub(crate) struct Line {
    pub words: Vec<SpokenWord>,
    /// Loudness 0 to 1, every 10 ms from the scene second `from`.
    pub loud: Vec<f64>,
    pub from: f64,
    pub to: f64,
    /// Where the words and the loudness came from, for the receipt.
    pub said: String,
}

impl Line {
    pub(crate) fn steps(&self, start: f64, step: f64, count: usize) -> Vec<VoiceStep> {
        voice_steps(
            &self.words,
            (&self.loud, self.from),
            (self.from, self.to),
            (start, step, count),
        )
    }
}

/// The voice alone when the layer plays a song: the vocal stem of the stretch, as 16 kHz mono,
/// kept in the stem cache.
fn song_voice(data_dir: &Path, file: &Path, from: f64, to: f64) -> Result<Vec<f32>, String> {
    let cache = kino_audio::DecodedClipCache::default();
    let audio = cache.get_or_decode(file).map_err(|e| e.to_string())?;
    let rate = f64::from(audio.sample_rate);
    let end = ((to * rate) as usize).min(audio.left.len());
    let begin = ((from * rate) as usize).min(end);
    let (bytes, modified) = file_stamp(file);
    let key = cache_key(&json!({
        "lips": 1, "file": [bytes, modified.to_string()], "from": begin, "to": end,
    }));
    let mut separator = kino_ml::stems::StemSeparator::new(data_dir);
    let right = if audio.right.len() == audio.left.len() {
        &audio.right
    } else {
        &audio.left
    };
    let made = separator
        .separate_or_load(
            data_dir,
            &key,
            &audio.left[begin..end],
            &right[begin..end],
            audio.sample_rate,
        )
        .map_err(|e| e.to_string())?;
    if made.backend != kino_ml::stems::StemBackend::DiskCache {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let _ = kino_store::CachePruner::new(data_dir).prune_stems(None, None, now);
    }
    let vocals = &made.stems.vocals;
    let each = (vocals.sample_rate / 16_000).max(1) as usize;
    Ok(vocals
        .left
        .chunks_exact(each)
        .zip(vocals.right.chunks_exact(each))
        .map(|(l, r)| (l.iter().sum::<f32>() + r.iter().sum::<f32>()) / (2 * each) as f32)
        .collect())
}

/// Reads the line: its words (given, or from the transcript) and how loud the voice is.
pub(crate) async fn read_line(
    svc: &AgentService,
    doc: &Document,
    voice: &Layer,
    given: Option<&str>,
    (from, to): (f64, f64),
) -> Result<Line, String> {
    let (_, file) = library_file(svc, voice)?;
    let song = voice.stem_mix.is_some() || crate::timeline_ops::music_beats(&file).is_some();
    // The file seconds the line plays, a little wider so its ends are measured too.
    let ends = [media_sound_time(voice, from), media_sound_time(voice, to)];
    let first = (ends[0].min(ends[1]) - 0.5).max(0.0);
    let last = ends[0].max(ends[1]) + 0.5;
    let data_dir = svc.config().data_dir.clone();
    let owned = file.clone();
    let samples = tokio::task::spawn_blocking(move || {
        if song {
            return song_voice(&data_dir, &owned, first, last);
        }
        let all = crate::audio_measure::decode_mono_at(&owned, 16_000)?;
        let end = ((last * 16_000.0) as usize).min(all.len());
        Ok(all[((first * 16_000.0) as usize).min(end)..end].to_vec())
    })
    .await
    .map_err(|e| e.to_string())??;
    let db = kino_ml::transcribe::energy_frames(&samples);
    let silence = kino_ml::transcribe::silence_level(&db);
    let shares = loud_shares(&db, silence);
    let count = ((to - from) / LOUD_STEP).ceil().max(0.0) as usize;
    let loud: Vec<f64> = (0..count)
        .map(|i| {
            let second = media_sound_time(voice, from + (i as f64 + 0.5) * LOUD_STEP) - first;
            shares
                .get((second / LOUD_STEP).max(0.0) as usize)
                .copied()
                .unwrap_or(0.0)
        })
        .collect();
    if !loud.iter().any(|v| *v > 0.0) {
        return Err(format!(
            "\"{}\" has no voice to hear from {} to {} s of the scene.",
            label(voice),
            round(from, 2),
            round(to, 2)
        ));
    }
    let transcript = match crate::transcripts::saved(&file, doc, None, &voice.src, true) {
        Some(kept) => Ok(kept),
        None => crate::transcripts::get(&file, doc, None, &voice.src).await,
    };
    let problem = transcript.as_ref().err().cloned();
    let heard: Vec<SpokenWord> = transcript
        .map(|t| t.words)
        .unwrap_or_default()
        .iter()
        .filter(|w| !w.unclear)
        .filter_map(|w| {
            let start = media_scene_time(voice, w.start)?;
            let end = media_scene_time(voice, w.end).unwrap_or(start);
            (end > from && start < to).then(|| SpokenWord {
                text: w.text.trim().to_string(),
                start,
                end: end.max(start + 0.03),
            })
        })
        .collect();
    let loudness = if song {
        "loudness from the song's vocal stem"
    } else {
        "loudness from the voice"
    };
    let (words, said) = match given {
        Some(text) if text.split_whitespace().count() == heard.len() => {
            let words = text
                .split_whitespace()
                .zip(heard)
                .map(|(text, word)| SpokenWord {
                    text: text.to_string(),
                    ..word
                })
                .collect();
            (words, "your words at the transcript's times".to_string())
        }
        Some(text) => {
            // Where the voice sounds, on the scene's clock.
            let mut sounding: Vec<(f64, f64)> = Vec::new();
            for (i, _) in loud.iter().enumerate().filter(|(_, v)| **v > 0.0) {
                let at = from + i as f64 * LOUD_STEP;
                match sounding.last_mut() {
                    Some(run) if at - run.1 < 0.15 => run.1 = at + LOUD_STEP,
                    _ => sounding.push((at, at + LOUD_STEP)),
                }
            }
            (
                place_words(text, &sounding),
                "your words spread over where the voice sounds (their count differs from the transcript, so their times are estimates)".to_string(),
            )
        }
        None if heard.is_empty() => (
            Vec::new(),
            match problem {
                Some(problem) => format!(
                    "no words ({}), so loudness alone opens the mouth and p, b, m are not known; words:\"...\" gives them",
                    problem.lines().next().unwrap_or_default()
                ),
                None => "no words heard there, so loudness alone opens the mouth and p, b, m are not known; words:\"...\" gives them".to_string(),
            },
        ),
        None => (heard, "words from the transcript".to_string()),
    };
    Ok(Line {
        words,
        loud,
        from,
        to,
        said: format!("{said}; {loudness}"),
    })
}

/// The layer's mouth, measured or kept.
pub(crate) async fn read_mouth(
    svc: &AgentService,
    layer: &Layer,
    asked: &Asked,
) -> Result<MouthCurve, String> {
    let (_, file) = library_file(svc, layer)?;
    let probing = file.clone();
    let video = tokio::task::spawn_blocking(move || probe_video(&probing))
        .await
        .map_err(|e| e.to_string())??;
    if video.0.max(video.1) > 2048 {
        return Err(format!(
            "\"{}\" is {}x{}; lip_sync reads files up to 2048 px (no 4K decoding). Import a 1080p copy and use it.",
            label(layer),
            video.0,
            video.1
        ));
    }
    let place = match asked.mouth {
        Some([x, y, w, h, at]) => {
            let owned = svc.clone();
            let (helper, info) =
                tokio::task::spawn_blocking(move || cutout_helper(&owned, "lip_sync", "track"))
                    .await
                    .map_err(|e| e.to_string())??;
            MouthPlace::Box {
                rect: [x, y, w, h].map(|v| v / 100.0),
                at,
                helper,
                info: Box::new(info),
                tracks: svc.config().data_dir.join("cache").join("tracks"),
            }
        }
        None => {
            let helper = lips_helper(svc.config().repo_root.clone()).await.ok_or(
                "lip_sync finds a face with Apple Vision through the kino-measure helper, which this kino does not have or is older than lip_sync (kino.app carries it on macOS; KINO_MEASURE_HELPER names a built one). Point at the mouth instead: mouth:{box:[x, y, w, h], at:<file second>}. Nothing was changed.",
            )?;
            MouthPlace::Face(helper)
        }
    };
    let stretch = Stretch::new(video.2, asked.file_from, asked.file_to);
    let cache = svc.config().data_dir.join("cache").join("mouths");
    let handle = tokio::runtime::Handle::current();
    let ends = asked.ends;
    let _turn = ONE_AT_A_TIME.lock().await;
    tokio::task::spawn_blocking(move || {
        measure(&file, video, stretch, &place, ends, &cache, &handle)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The measure helper, when it can read lips.
async fn lips_helper(repo_root: Option<PathBuf>) -> Option<PathBuf> {
    let path = HelperDiscovery::for_current_process(repo_root).resolve(HelperKind::Measure)?;
    let able = kino_platform::helpers::MeasureHelper::new(&path)
        .abilities(None)
        .await
        .ok()?;
    able.lips.then_some(path)
}

/// The clip frame the layer shows at each step.
pub(crate) fn shown_frames(
    layer: &Layer,
    stretch: Stretch,
    start: f64,
    step: f64,
    count: usize,
) -> Vec<Option<usize>> {
    (0..count)
        .map(|i| {
            let state = media_frame_state(layer, start + (i as f64 + 0.5) * step);
            state
                .visible
                .then(|| stretch.index_at(state.source_time))
                .flatten()
        })
        .collect()
}

/// The score in words: `open 41%, closed 50%, p/b/m closed 2 of 6`.
pub(crate) fn score_text(score: &LipScore) -> String {
    let share = |v: Option<f64>| v.map_or("none".into(), |v| format!("{}%", (v * 100.0).round()));
    let mut text = format!("open {}, closed {}", share(score.open), share(score.closed));
    if score.lips > 0 {
        text.push_str(&format!(
            ", p/b/m closed {} of {}",
            score.lips_met, score.lips
        ));
    }
    text
}

/// The frames of the shot the layer shows most, with the openings as shares of that shot's own
/// range: (first, end).
pub(crate) fn main_shot(
    clip: &mut ClipFrames,
    shown: &[Option<usize>],
) -> Result<(usize, usize), String> {
    let shots = clip.shots();
    let mut counts = std::collections::BTreeMap::new();
    for frame in shown.iter().flatten() {
        *counts.entry(shots[*frame]).or_insert(0usize) += 1;
    }
    let shot = counts
        .iter()
        .max_by_key(|(_, count)| **count)
        .map(|(shot, _)| *shot)
        .ok_or("The layer shows none of the frames that were read.")?;
    let first = shots.iter().position(|s| *s == shot).unwrap_or(0);
    let end = shots
        .iter()
        .rposition(|s| *s == shot)
        .map_or(shots.len(), |i| i + 1);
    let own = open_shares(&clip.open[first..end], 0.15)
        .ok_or("The mouth hardly moves in the shot this layer shows, so there are no open and closed frames to choose from. Use a shot where the character talks.")?;
    clip.open[first..end].clone_from_slice(&own);
    Ok((first, end))
}

/// The mouth field as [x, y, w, h, at] in % of the frame; `at` falls back to the first frame the
/// layer shows.
fn mouth_of(op: &Value, at: f64) -> Result<Option<[f64; 5]>, String> {
    let mouth = match op.get("mouth") {
        None | Some(Value::Null) => return Ok(None),
        Some(mouth) => mouth,
    };
    let at = mouth
        .get("at")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(at);
    let [x, y, w, h] = match (number_list(mouth, "box", 4), number_list(mouth, "point", 2)) {
        (None, None) if ends_of(op)?.is_some() => return Ok(None),
        (Some(b), _) if b[2] > 0.0 && b[3] > 0.0 => [b[0], b[1], b[2], b[3]],
        (None, Some(p)) => [p[0] - 6.0, p[1] - 8.0, 12.0, 16.0],
        _ => {
            return Err("mouth is {point:[x, y]} or {box:[x, y, w, h]} in % of the source frame, with at, the file second it is there (look {mode:\"source\"} shows it).".into());
        }
    };
    let (x, y) = (x.clamp(0.0, 98.0), y.clamp(0.0, 98.0));
    Ok(Some([x, y, w.min(100.0 - x), h.min(100.0 - y), at]))
}

/// mouth.shut and mouth.open: both or neither.
fn ends_of(op: &Value) -> Result<Option<(f64, f64)>, String> {
    let second = |key: &str| op.get("mouth")?.get(key)?.as_f64();
    match (second("shut"), second("open")) {
        (Some(shut), Some(open)) => Ok(Some((shut, open))),
        (None, None) => Ok(None),
        _ => Err("mouth.shut and mouth.open go together: the file second of a frame with the mouth shut and of one with it wide open.".into()),
    }
}

/// The shot of the file (from, to) the clip plays most of between two file seconds: a box followed
/// over a cut lands on something else, and another shot may show another person.
fn shot_shown_most(cuts: &[f64], low: f64, high: f64) -> (f64, f64) {
    // Kept cuts are rounded; a little later is still before the shot's second frame.
    let edges: Vec<f64> = std::iter::once(0.0)
        .chain(cuts.iter().map(|cut| cut + 0.015))
        .chain([f64::INFINITY])
        .collect();
    let shown = |shot: &[f64]| shot[1].min(high) - shot[0].max(low);
    edges
        .windows(2)
        .max_by(|a, b| shown(a).total_cmp(&shown(b)))
        .map_or((0.0, f64::INFINITY), |shot| (shot[0], shot[1]))
}

/// Refuses a mouth given at a file second outside the part that is read: there the box would be
/// put on another frame than the one it was seen in.
fn mouth_in_reach(asked: &Asked) -> Result<(), String> {
    match asked.mouth {
        Some([.., at]) if at < asked.file_from - 0.1 || at > asked.file_to + 0.1 => Err(format!(
            "mouth.at {} is not in the part of the file lip_sync reads for this clip ({} to {} s, inside the shot it plays most); give the mouth at a second in there. Nothing was changed.",
            round(at, 2),
            round(asked.file_from, 2),
            round(asked.file_to, 2)
        )),
        _ => Ok(()),
    }
}

/// The op (see the top of this file).
pub async fn apply(svc: &AgentService, doc: &Document, op: &Value) -> Result<Reached, String> {
    let mut work = doc.clone();
    let scene = scene_of(&mut work, op)?.clone();
    let index = layer_index(&scene, op, "lip_sync")?;
    let current = &scene.layers[index];
    let name = label(current).to_string();
    if current.layer_type != LayerType::Video {
        return Err(format!(
            "lip_sync moves the mouth of a video layer; \"{name}\" is a {} layer.",
            current.layer_type.as_str()
        ));
    }
    let voice_id = op
        .get("voiceId")
        .and_then(Value::as_str)
        .ok_or("lip_sync needs voice: the layer that speaks or sings.")?;
    let voice = scene
        .layers
        .iter()
        .find(|l| l.id == voice_id)
        .ok_or("lip_sync voice is a layer in the same scene as the clip.")?;
    if voice.id == current.id {
        return Err("lip_sync voice is another layer than the clip: the line its mouth should follow. A clip already matches its own sound.".into());
    }
    if !matches!(voice.layer_type, LayerType::Audio | LayerType::Video) {
        return Err(format!(
            "lip_sync voice is an audio or video layer; \"{}\" is a {} layer.",
            label(voice),
            voice.layer_type.as_str()
        ));
    }
    let character = op.get("character") == Some(&json!(true));

    // The clip without an earlier lip sync, so a second run starts from the same place.
    let mut layer = current.clone();
    layer.animations.retain(|a| a.name() != KEYS_NAME);
    let removed: Vec<String> = current
        .animations
        .iter()
        .filter(|a| a.name() == KEYS_NAME)
        .map(|a| a.id().to_string())
        .collect();
    if animates_clip_time(&layer) {
        return Err(format!(
            "\"{name}\" already has clipTime keys of its own; remove those first, so there is one place that says which frame shows."
        ));
    }
    if !character && (animates_speed(&layer) || kino_anim::is_reversed(&layer)) {
        return Err(format!(
            "\"{name}\" has speed keys or plays backward. For a real person lip_sync plays one stretch forward at one steady speed: remove those first."
        ));
    }
    let plays = media_playback_range(&layer, scene.duration)
        .ok_or_else(|| format!("\"{name}\" does not play in this scene."))?;
    let speaks = media_playback_range(voice, scene.duration)
        .ok_or_else(|| format!("\"{}\" does not play in this scene.", label(voice)))?;
    let second = |key: &str| {
        op.get(key)
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
    };
    // Rounded once here, so a later look reads (and finds kept) the same stretch of the voice.
    let round3 = |v: f64| round(v, 3);
    let from = round3(
        second("from")
            .unwrap_or(0.0)
            .max(plays.start)
            .max(speaks.start),
    );
    let to = round3(
        second("to")
            .unwrap_or(f64::INFINITY)
            .min(plays.end)
            .min(speaks.end),
    );
    if to - from < 0.3 {
        return Err(format!(
            "\"{name}\" plays {} to {} s and \"{}\" plays {} to {} s; lip_sync needs them together for at least 0.3 s.",
            round(plays.start, 2),
            round(plays.end, 2),
            label(voice),
            round(speaks.start, 2),
            round(speaks.end, 2)
        ));
    }
    if plays.end - plays.start > MAX_LINE {
        return Err(format!(
            "\"{name}\" plays for {} s; lip_sync works on up to {MAX_LINE} s of a clip. Cut the part with the line off with split_layer and sync that piece.",
            round(plays.end - plays.start, 1)
        ));
    }

    let source = |t: f64| media_frame_state(&layer, t).source_time;
    let ends = [source(plays.start), source(plays.end)];
    let (low, high) = (ends[0].min(ends[1]), ends[0].max(ends[1]));
    let length = if layer.media_source_duration > 0.0 {
        layer.media_source_duration
    } else {
        high
    };
    let around = if character {
        AROUND
    } else {
        // A real person: any stretch near here may fit better.
        ((crate::mouth_curve::MAX_SECONDS - (high - low)) / 2.0).max(0.0)
    };
    let cuts = crate::review::ensure_file_shots(svc, &layer.src).await.cuts;
    let shot = shot_shown_most(&cuts.unwrap_or_default(), low, high);
    let (file_from, file_to) = (
        round3((low - around).max(shot.0)),
        round3((high + around).min(length).min(shot.1)),
    );
    let asked = Asked {
        voice: voice.id.clone(),
        words: op
            .get("words")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|w| !w.is_empty())
            .map(str::to_string),
        from,
        to,
        character,
        mouth: mouth_of(
            op,
            round3(source(plays.start)).clamp(file_from, file_to.max(file_from)),
        )?,
        ends: ends_of(op)?,
        file_from,
        file_to,
    };
    mouth_in_reach(&asked)?;
    let curve = read_mouth(svc, &layer, &asked).await?;
    let line = read_line(svc, doc, voice, asked.words.as_deref(), (from, to)).await?;

    let stretch = curve.stretch();
    let step = 1.0 / stretch.fps;
    let count = (((plays.end - plays.start) / step).round() as usize).max(1);
    let wanted = line.steps(plays.start, step, count);
    let before_frames = shown_frames(&layer, stretch, plays.start, step, count);
    let mut clip = curve.frames();
    let mut notes: Vec<String> = Vec::new();
    let mut steps: Vec<Value> = removed
        .iter()
        .map(|id| json!({ "type": "delete_animation", "sceneId": scene.id, "layerId": layer.id, "animationId": id }))
        .collect();
    let mut properties = json!({});
    if layer.volume > 0.0 {
        properties["volume"] = json!(0);
        notes.push("its own sound is off (volume 0)".into());
    }
    let mut path = None;
    let mut part = (0, curve.open.len());
    if character {
        let (first, end) = main_shot(&mut clip, &before_frames)?;
        part = (first, end);
        if before_frames
            .iter()
            .filter(|f| f.is_none_or(|f| f < first || f >= end))
            .count()
            > 2
        {
            notes.push("it showed more than one shot; only the longest is used now (split_layer first to keep the others)".into());
        }
        let own = ClipFrames {
            open: clip.open[first..end].to_vec(),
            looks: clip.looks[first..end].to_vec(),
        };
        let found: Vec<usize> = best_path(&own, &wanted)
            .ok_or("No frames to choose from.")?
            .into_iter()
            .map(|f| f + first)
            .collect();
        let keys = path_keys(&found, plays.start, stretch.second(0), step);
        for run in keys.chunks(KEYS_EACH) {
            let (start, last) = (run[0], run[run.len() - 1]);
            let duration = (last.0 - start.0).max(0.001);
            let at = |t: f64| ((t - start.0) / duration).clamp(0.0, 1.0);
            let mut listed: Vec<Value> = run
                .iter()
                .map(|(t, v)| json!({ "t": at(*t), "value": { "clipTime": round(*v, 4) } }))
                .collect();
            if listed.len() == 2 {
                // Keys come in threes at least: the middle of one straight run.
                listed.insert(
                    1,
                    json!({ "t": 0.5, "value": { "clipTime": (start.1 + last.1) / 2.0 } }),
                );
            }
            steps.push(json!({
                "type": "add_animation", "sceneId": scene.id, "layerId": layer.id,
                "animation": {
                    "kind": "custom", "name": KEYS_NAME, "start": start.0, "duration": duration,
                    "easing": "linear", "from": { "clipTime": round(start.1, 4) },
                    "to": { "clipTime": round(last.1, 4) }, "keys": listed,
                },
            }));
        }
        if layer.media_duration <= 0.0 {
            properties["mediaDuration"] = json!(plays.end - plays.start);
        }
        path = Some((found, keys.len()));
    } else {
        let (start, speed) = best_stretch(&clip, &wanted).ok_or_else(|| {
            format!(
                "No stretch of {} s inside one shot was found near what \"{name}\" plays, so nothing was changed.",
                round(plays.end - plays.start, 2)
            )
        })?;
        properties["mediaOffset"] = json!(round(stretch.second(start) + step * 0.05, 4));
        properties["mediaSpeed"] = json!(speed);
        notes.push(format!(
            "treated as a real person: it now plays from file second {} at one steady speed ({speed}x), every frame in order. character:true is only for a drawn, animated or puppet character",
            round(stretch.second(start), 2)
        ));
    }
    if properties.as_object().is_some_and(|p| !p.is_empty()) {
        steps.push(json!({ "type": "update_layer", "sceneId": scene.id, "layerId": layer.id, "properties": properties }));
    }
    let applied =
        apply_operations(doc, &steps, &OperationContext::default()).map_err(|e| e.to_string())?;
    let mut next = applied.document;
    let kept = scene_layer(&mut next, &scene, &layer.id).ok_or("The clip is gone.")?;
    kept.extra.insert("lipSync".into(), json!(asked));
    let after_frames = shown_frames(kept, stretch, plays.start, step, count);

    let before = score(&clip, &wanted, &before_frames);
    let after = score(&clip, &wanted, &after_frames);
    if after.whole() < before.whole() + WORTH_IT {
        return Err(format!(
            "lip_sync found nothing better for \"{name}\": as it plays now {}; the best choice gives {}. Nothing was changed.{}",
            score_text(&before),
            score_text(&after),
            if character {
                " Another shot of the character talking may fit."
            } else {
                ""
            }
        ));
    }
    let mut text = format!(
        "lip_sync \"{name}\" to \"{}\" {}-{} s ({} words). Mouth matches the voice: before {}; after {}",
        label(voice),
        round(from, 2),
        round(to, 2),
        line.words.len(),
        score_text(&before),
        score_text(&after)
    );
    if after.unseen > 0 {
        text.push_str(&format!(
            " (mouth not seen in {} of {count} frames)",
            after.unseen
        ));
    }
    if let Some((path, keys)) = path {
        let facts = retime_facts(&clip, &path);
        notes.insert(
            0,
            format!(
                "{keys} clipTime keys named \"{KEYS_NAME}\": of {count} frames {} step back (at most {}), {} held, {} skip ahead; the largest jump outside the mouth is {}x the largest in plain playing",
                facts.back_steps,
                facts.furthest_back,
                facts.held_steps,
                facts.skipped,
                round(facts.largest_jump, 1)
            ),
        );
    }
    notes.push(format!(
        "mouth read {} in {} of {} frames",
        if asked.mouth.is_some() {
            "in the box you gave, followed"
        } else {
            "by Apple Vision"
        },
        curve.seen(),
        curve.open.len()
    ));
    if let Some(doubt) = curve.doubt(part.0, part.1) {
        notes.insert(0, doubt);
    }
    notes.push(line.said.clone());
    text.push_str(&format!(
        "; {}. See it: look {{mode:\"motion\", ref:\"lips\", layer:{}}}",
        notes.join("; "),
        json!(name)
    ));
    Ok(Reached {
        document: next,
        notes: vec![text],
    })
}

fn scene_layer<'a>(doc: &'a mut Document, scene: &Scene, id: &str) -> Option<&'a mut Layer> {
    doc.scenes
        .iter_mut()
        .find(|s| s.id == scene.id)?
        .layers
        .iter_mut()
        .find(|l| l.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mouth_is_a_point_or_a_box_and_the_shot_shown_most_is_the_one_used() {
        let point = mouth_of(&json!({ "mouth": { "point": [50, 40] } }), 2.0).unwrap();
        assert_eq!(point, Some([44.0, 32.0, 12.0, 16.0, 2.0]));
        let boxed = json!({ "mouth": { "box": [90, 40, 20, 10], "at": 3.5 } });
        assert_eq!(
            mouth_of(&boxed, 2.0).unwrap(),
            Some([90.0, 40.0, 10.0, 10.0, 3.5])
        );
        assert!(mouth_of(&json!({ "mouth": { "box": [1, 2] } }), 0.0).is_err());
        let named = json!({ "mouth": { "shut": 1, "open": 2.5 } });
        assert_eq!(
            mouth_of(&named, 0.0).unwrap(),
            None,
            "Vision still finds the face"
        );
        assert_eq!(ends_of(&named).unwrap(), Some((1.0, 2.5)));
        assert!(ends_of(&json!({ "mouth": { "shut": 1 } })).is_err());
        assert_eq!(mouth_of(&json!({}), 0.0).unwrap(), None);

        assert_eq!(shot_shown_most(&[], 3.0, 5.0), (0.0, f64::INFINITY));
        assert_eq!(
            shot_shown_most(&[0.88, 4.58, 6.5], 0.9, 6.0),
            (0.895, 4.595)
        );

        // A second the clip's part of the file does not hold is refused, not moved.
        let asked = |at: f64| Asked {
            voice: "reading".into(),
            words: None,
            from: 0.0,
            to: 3.0,
            character: true,
            mouth: Some([44.0, 32.0, 12.0, 16.0, at]),
            ends: None,
            file_from: 8.0,
            file_to: 15.0,
        };
        assert!(mouth_in_reach(&asked(9.0)).is_ok());
        assert!(
            mouth_in_reach(&asked(3.5))
                .unwrap_err()
                .contains("8 to 15 s")
        );

        // Two shots; the layer shows the second one most.
        let mut clip = ClipFrames {
            open: (0..40).map(|i| Some((i % 5) as f64 / 8.0)).collect(),
            looks: (0..40)
                .map(|i| vec![if i < 15 { 0.1 } else { 0.8 }; 4])
                .collect(),
        };
        let shown: Vec<Option<usize>> = (10..30).map(Some).collect();
        assert_eq!(main_shot(&mut clip, &shown), Ok((15, 40)));
        assert_eq!(clip.open[19], Some(1.0), "shares of this shot's own range");
        let still = &mut ClipFrames {
            open: vec![Some(0.5); 40],
            ..clip
        };
        assert!(
            main_shot(still, &shown)
                .unwrap_err()
                .contains("hardly moves")
        );
    }
}
