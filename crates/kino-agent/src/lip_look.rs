//! Seeing lip sync without playing it.
//!
//! - `look {mode:"motion", ref:"lips", layer}`: the mouth of a synced clip every few frames, drawn
//!   by the renderer that makes the video, under the words and the voice, with the clip as it
//!   played before in a second row. The numbers are the receipt's, measured again.
//! - one line in `look {mode:"source"}` that names lip_sync, only when the clip shows a clear face
//!   and another layer of the project says or sings something.

use std::path::Path;

use kino_anim::media_playback_range;
use kino_audio_plan::lip_sync::{OPEN_AT, VoiceStep, score};
use kino_platform::helpers::{HelperDiscovery, HelperKind, MeasureHelper, MeasureJobs};
use kino_render_gpu::ffmpeg_pipe::RgbaFrameBuffer;
use kino_render_gpu::look::{CropRect, LookCanvas};
use kino_schema::{Document, Layer, LayerType, Scene};
use kino_store::AgentCodes;
use serde_json::{Value, json};

use crate::AgentService;
use crate::file_cache::{cache_key, file_stamp, prune};
use crate::lip_sync_op::{
    Asked, KEYS_NAME, Line, main_shot, read_line, read_mouth, score_text, shown_frames,
};
use crate::mouth_curve::MouthCurve;
use crate::numbers::round;
use crate::refs::{RefKind, RefResolver, ref_name};
use crate::stage_media::StageMedia;
use crate::track_op::{library_file, probe_video, track_size};
use crate::types::{AgentError, ToolResponse};

/// The picture: mouths in a row, rows on a page, and the clip frames between two mouths.
const ACROSS: usize = 14;
const MOST_ROWS: usize = 3;
const EVERY: usize = 3;
const TILE: u32 = 104;
const LEFT: u32 = 64;
const WORDS: u32 = 20;
const CURVE: u32 = 46;

const TEXT: [u8; 4] = [235, 235, 235, 255];
const VOICE: [u8; 4] = [240, 140, 60, 150];
const NOW: [u8; 4] = [90, 220, 235, 255];
const BEFORE: [u8; 4] = [150, 150, 150, 255];

fn bad(text: impl Into<String>) -> AgentError {
    AgentError::InvalidInput(text.into())
}

/// The clip alone in a scene of its own size, with only the moves that pick its frames.
fn alone(scene: &Scene, layer: &Layer, (w, h): (u32, u32), synced: bool) -> Document {
    let mut clip = kino_schema::create_layer(LayerType::Video);
    clip.id = layer.id.clone();
    (clip.x, clip.y) = (0.0, 0.0);
    (clip.width, clip.height) = (f64::from(w), f64::from(h));
    clip.src = layer.src.clone();
    clip.volume = 0.0;
    clip.media_offset = layer.media_offset;
    clip.media_speed = layer.media_speed;
    clip.media_reverse = layer.media_reverse;
    clip.media_duration = layer.media_duration;
    clip.media_source_duration = layer.media_source_duration;
    clip.playback_windows = layer.playback_windows.clone();
    clip.animations = layer
        .animations
        .iter()
        .filter(|a| kino_ops::helpers::changes_speed(a) && (synced || a.name() != KEYS_NAME))
        .cloned()
        .collect();
    let mut doc = kino_schema::create_document();
    let only = &mut doc.scenes[0];
    (only.width, only.height) = (f64::from(w), f64::from(h));
    only.duration = scene.duration;
    only.layers = vec![clip];
    doc
}

/// The square to show around a mouth, the same size in every tile.
fn crop_around(mouth: [f64; 4], side: f64, frame: &RgbaFrameBuffer) -> CropRect {
    let (w, h) = (f64::from(frame.width), f64::from(frame.height));
    let side = side.min(w).min(h);
    let x = ((mouth[0] + mouth[2] / 2.0) * w - side / 2.0).clamp(0.0, w - side);
    let y = ((mouth[1] + mouth[3] / 2.0) * h - side / 2.0).clamp(0.0, h - side);
    CropRect {
        x: x as u32,
        y: y as u32,
        width: side as u32,
        height: side as u32,
    }
}

/// One row of mouths: what the layer shows and its curve.
struct Row {
    name: &'static str,
    ink: [u8; 4],
    /// The clip frame at every step of the line.
    shown: Vec<Option<usize>>,
    /// The picture at every `EVERY`th step.
    frames: Vec<RgbaFrameBuffer>,
}

struct Sheet<'a> {
    line: &'a Line,
    voice: &'a [VoiceStep],
    open: &'a [Option<f64>],
    curve: &'a MouthCurve,
    rows: &'a [Row],
    from: f64,
    step: f64,
}

fn draw(sheet: &Sheet) -> Result<RgbaFrameBuffer, AgentError> {
    let steps = sheet.voice.len();
    let band_steps = ACROSS * EVERY;
    let bands = steps.div_ceil(band_steps).max(1);
    let row = TILE + 4;
    let band = WORDS + CURVE + 6 + row * sheet.rows.len() as u32 + 10;
    let width = LEFT + ACROSS as u32 * row;
    let mut canvas = LookCanvas::dark(width, band * bands as u32)?;
    // The side of every crop: the usual mouth, with room around it.
    let mut sides: Vec<f64> = sheet
        .curve
        .mouths
        .iter()
        .flatten()
        .map(|m| m[2].max(m[3]))
        .collect();
    sides.sort_by(f64::total_cmp);
    let share = sides.get(sides.len() / 2).copied().unwrap_or(0.2);
    for index in 0..bands {
        let top = band * index as u32;
        let first = index * band_steps;
        let last = (first + band_steps).min(steps);
        let start = sheet.from + first as f64 * sheet.step;
        let x =
            |t: f64| LEFT as f32 + ((t - start) / sheet.step) as f32 * row as f32 / EVERY as f32;
        let floor = (top + WORDS + CURVE) as f32;
        let y = |open: f64| floor - open as f32 * (CURVE - 4) as f32;
        canvas.draw_text("voice", 4, floor as i32 - 26, 1, VOICE);
        canvas.fill_rect(
            LEFT as f32,
            floor,
            (width - LEFT) as f32,
            1.0,
            [90, 90, 90, 255],
        );
        let end = sheet.from + last as f64 * sheet.step;
        for word in &sheet.line.words {
            if word.start >= start - 0.01 && word.start < end {
                let at = x(word.start);
                canvas.draw_text(&word.text, at as i32 + 3, top as i32 + 6, 1, TEXT);
                canvas.fill_rect(
                    at,
                    (top + 4) as f32,
                    1.0,
                    WORDS as f32,
                    [110, 110, 110, 255],
                );
            }
        }
        for at in first..last {
            let t = sheet.from + at as f64 * sheet.step;
            let wanted = sheet.voice[at];
            let next = x(t + sheet.step);
            if wanted.weight > 0.0 {
                canvas.fill_rect(
                    x(t),
                    y(wanted.open),
                    next - x(t),
                    floor - y(wanted.open),
                    VOICE,
                );
                if wanted.lips_meet {
                    // p, b, m: the lips meet here.
                    canvas.fill_rect(x(t), floor, next - x(t), 4.0, [240, 70, 90, 255]);
                }
            }
            for row in sheet.rows.iter().rev() {
                let open = |i: usize| {
                    row.shown
                        .get(i)
                        .copied()
                        .flatten()
                        .and_then(|f| sheet.open.get(f).copied().flatten())
                };
                if let (Some(a), Some(b)) = (open(at), open(at + 1))
                    && at + 1 < last
                {
                    let thick = if row.ink == NOW { 2.0 } else { 1.0 };
                    let middle = |t: f64| x(t + sheet.step / 2.0);
                    canvas.stroke_line(
                        middle(t),
                        y(a),
                        middle(t + sheet.step),
                        y(b),
                        thick,
                        row.ink,
                        None,
                    );
                }
            }
        }
        for (n, each) in sheet.rows.iter().enumerate() {
            let y = top + WORDS + CURVE + 6 + n as u32 * row;
            canvas.draw_text(each.name, 4, (y + TILE / 2) as i32, 1, each.ink);
            for (place, at) in (first..last).step_by(EVERY).enumerate() {
                let Some(frame) = each.frames.get(at / EVERY) else {
                    continue;
                };
                let left = LEFT + place as u32 * row;
                let mouth = each.shown[at].and_then(|f| {
                    // The nearest frame whose mouth was seen, so a lost one still shows the face.
                    (0..12).find_map(|away| {
                        [f.checked_sub(away), Some(f + away)]
                            .into_iter()
                            .flatten()
                            .find_map(|f| sheet.curve.mouths.get(f).copied().flatten())
                    })
                });
                let side = share * f64::from(frame.width.max(frame.height)) * 1.25;
                let crop = mouth.map(|m| crop_around(m, side.max(24.0), frame));
                let (w, h) = if crop.is_some() {
                    (TILE, TILE)
                } else {
                    (TILE, TILE * frame.height / frame.width.max(1))
                };
                canvas.draw_rgba(frame, crop, left as i32, y as i32, w, h)?;
                let wanted = sheet.voice[at];
                let time = sheet.from + at as f64 * sheet.step;
                let word = match wanted {
                    v if v.weight < 0.5 => "",
                    v if v.open >= 0.4 => " open",
                    v if v.open <= 0.2 => " shut",
                    _ => "",
                };
                canvas.draw_tile_badge(&format!("{time:.2}{word}"), left, y + TILE, 1);
            }
        }
    }
    Ok(canvas.into_rgba())
}

/// `look {mode:"motion", ref:"lips", layer, from?, to?}`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn look_lips(
    svc: &AgentService,
    project_id: &str,
    rev: u64,
    doc: &Document,
    scene: &Scene,
    codes: &AgentCodes,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let synced = |l: &&Layer| l.extra.contains_key("lipSync");
    let (scene, layer) = match input["layer"].as_str() {
        Some(raw) => {
            let id = RefResolver::new(doc, codes)
                .resolve(raw, RefKind::Layer)
                .map_err(|e| bad(e.message))?;
            doc.scenes
                .iter()
                .find_map(|s| Some((s, s.layers.iter().find(|l| l.id == id)?)))
                .ok_or_else(|| bad(format!("There is no layer \"{raw}\".")))?
        }
        None => (
            scene,
            scene.layers.iter().find(synced).ok_or_else(|| {
                bad("No clip in this scene has a lip sync. Make one with edit: {op:\"lip_sync\", layer, voice}.")
            })?,
        ),
    };
    let name = ref_name(&layer.id, codes);
    let asked: Asked = layer
        .extra
        .get("lipSync")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .ok_or_else(|| {
            bad(format!(
                "{name} has no lip sync. Make one with edit: {{op:\"lip_sync\", layer:\"{name}\", voice:<the layer that speaks>}}."
            ))
        })?;
    let voice = scene
        .layers
        .iter()
        .find(|l| l.id == asked.voice)
        .ok_or_else(|| {
            bad(format!(
                "The voice {name} was synced to is gone; run lip_sync again."
            ))
        })?;
    let number = |key: &str| input[key].as_f64();
    let plays = media_playback_range(layer, scene.duration)
        .ok_or_else(|| bad(format!("{name} does not play in this scene.")))?;
    let line_from = asked.from.max(plays.start);
    let line_to = asked.to.min(plays.end);
    if line_to - line_from < 0.05 {
        return Err(bad(format!(
            "{name} was synced to {}-{} s of the scene and now plays {} to {} s, so none of that line is left; run lip_sync again.",
            round(asked.from, 2),
            round(asked.to, 2),
            round(plays.start, 2),
            round(plays.end, 2)
        )));
    }
    let read = read_mouth(svc, layer, &asked).await.map_err(bad)?;
    let line = read_line(
        svc,
        doc,
        voice,
        asked.words.as_deref(),
        (line_from, line_to),
    )
    .await
    .map_err(bad)?;
    let stretch = read.stretch();
    let step = 1.0 / stretch.fps;
    let from = number("from")
        .unwrap_or(line_from)
        .clamp(line_from, line_to);
    let most = (MOST_ROWS * ACROSS * EVERY) as f64 * step;
    let to = number("to")
        .unwrap_or(line_to)
        .clamp(from + step, line_to.max(from + step))
        .min(from + most);
    let steps = |from: f64, to: f64| (((to - from) / step).round() as usize).max(1);

    // The clip before: the same layer without the keys (a real person's is not kept).
    let mut plain = layer.clone();
    plain.animations.retain(|a| a.name() != KEYS_NAME);
    let has_keys = plain.animations.len() < layer.animations.len();
    let mut clip = read.frames();
    let whole = steps(line_from, line_to);
    let after = shown_frames(layer, stretch, line_from, step, whole);
    if asked.character {
        main_shot(&mut clip, &after).map_err(bad)?;
    }
    let all = line.steps(line_from, step, whole);
    let now = score(&clip, &all, &after);
    let mut text = format!(
        "lips {name}: \"{}\" {}-{} s (drawn: {}-{} s), {}. now {}",
        voice.name,
        round(line_from, 2),
        round(line_to, 2),
        round(from, 2),
        round(to, 2),
        line.said,
        score_text(&now)
    );
    let mut data = json!({
        "rev": rev, "mode": "motion", "layer": name,
        "now": { "open": now.open, "closed": now.closed, "lips": now.lips, "lipsMet": now.lips_met },
    });
    if has_keys {
        let before = score(
            &clip,
            &all,
            &shown_frames(&plain, stretch, line_from, step, whole),
        );
        text.push_str(&format!("; before {}", score_text(&before)));
        data["before"] = json!({
            "open": before.open, "closed": before.closed, "lips": before.lips, "lipsMet": before.lips_met,
        });
    }

    let (_, file) = library_file(svc, layer).map_err(bad)?;
    let count = steps(from, to);
    let times: Vec<f64> = (0..count)
        .step_by(EVERY)
        .map(|i| from + (i as f64 + 0.5) * step)
        .collect();
    let mut rows = vec![("now", NOW, layer.clone(), true)];
    if has_keys {
        rows.push(("before", BEFORE, plain, false));
    }
    let media = StageMedia::new(svc.media());
    let scene_owned = scene.clone();
    let voice_steps = line.steps(from, step, count);
    let data_dir = svc.config().data_dir.clone();
    let project = project_id.to_string();
    let path = tokio::task::spawn_blocking(move || {
        let (w, h, _) = probe_video(&file).map_err(bad)?;
        let rows = rows
            .into_iter()
            .map(|(name, ink, layer, synced)| {
                let doc = alone(&scene_owned, &layer, (w, h), synced);
                let edge = w.max(h).min(1280);
                let (frames, ..) =
                    crate::look::render_times(&media, &doc, &doc.scenes[0], &times, edge, false)?;
                Ok(Row {
                    name,
                    ink,
                    shown: shown_frames(&layer, stretch, from, step, count),
                    frames,
                })
            })
            .collect::<Result<Vec<Row>, AgentError>>()?;
        let missing = media.problems();
        if !missing.is_empty() {
            return Err(AgentError::Internal(missing.join("; ")));
        }
        let picture = draw(&Sheet {
            line: &line,
            voice: &voice_steps,
            open: &clip.open,
            curve: &read,
            rows: &rows,
            from,
            step,
        })?;
        crate::look::cache_picture(&data_dir, &project, "lips", rev, &picture)
    })
    .await
    .map_err(|e| AgentError::Internal(format!("lips worker failed: {e}")))??;
    text.push_str(&format!(
        "\nEvery {EVERY} frames. Orange: how open the voice wants the mouth, red under it: p, b, m (lips meet). Blue: the mouth now{}. Under each mouth: the scene second and what the voice wants. A mouth counts as open from {}% of its widest.",
        if has_keys { ", gray: before" } else { "" },
        (OPEN_AT * 100.0).round()
    ));
    if to < line_to - step {
        text.push_str(&format!(
            "\nMore: look {{mode:\"motion\", ref:\"lips\", layer:\"{name}\", from:{}}}",
            round(to, 2)
        ));
    }
    text.push_str(&format!("\nimage {}", path.display()));
    data["path"] = json!(path);
    Ok(ToolResponse::ok(data, text))
}

/// Frames looked at for a clear face, and how many answers are kept.
const FACE_FRAMES: usize = 6;
const FACES_KEPT: usize = 200;
/// A face this tall (share of the picture) shows its mouth well enough.
const CLEAR_FACE: f64 = 0.22;

/// In how many of `FACE_FRAMES` frames over a video Vision finds a face tall enough. Kept in
/// `cache/clear-faces` by the file's size and modified time.
async fn clear_faces(svc: &AgentService, file: &Path) -> Option<usize> {
    let cache = svc.config().data_dir.join("cache").join("clear-faces");
    let (bytes, modified) = file_stamp(file);
    let key = cache_key(&json!({ "clear": 1, "file": [bytes, modified.to_string()] }));
    let kept = cache.join(format!("{key}.json"));
    if let Some(count) = std::fs::read(&kept)
        .ok()
        .and_then(|text| serde_json::from_slice::<Value>(&text).ok())
        .and_then(|v| v["clear"].as_u64())
    {
        return Some(count as usize);
    }
    let helper = HelperDiscovery::for_current_process(svc.config().repo_root.clone())
        .resolve(HelperKind::Measure)
        .map(MeasureHelper::new)?;
    if !helper.abilities(None).await.ok()?.lips {
        return None;
    }
    let owned = file.to_path_buf();
    let (size, frames) = tokio::task::spawn_blocking(move || {
        let config = kino_render_gpu::FfmpegPipeConfig::default();
        let probe = kino_render_gpu::ffmpeg_pipe::probe_media(&config, &owned).ok()?;
        let (w, h, length) = (probe.width?, probe.height?, probe.duration_secs?);
        if w.max(h) > 2048 {
            return None;
        }
        let size = track_size(w, h);
        let frames: Vec<Vec<u8>> = (0..FACE_FRAMES)
            .filter_map(|i| {
                let at = (i as f64 + 0.5) / FACE_FRAMES as f64 * length;
                let out = crate::track_op::decode_command(&owned, at, 1, 30.0, size)
                    .arg("pipe:1")
                    .stdin(std::process::Stdio::null())
                    .output()
                    .ok()?;
                (out.stdout.len() == size.0 as usize * size.1 as usize * 4).then_some(out.stdout)
            })
            .collect();
        Some((size, frames))
    })
    .await
    .ok()??;
    let asked: Vec<(MeasureJobs, &[u8])> = frames
        .iter()
        .map(|f| (MeasureJobs::new(MeasureJobs::LIPS), f.as_slice()))
        .collect();
    let answers = helper
        .measure_frames(size.0, size.1, &asked, None)
        .await
        .ok()?;
    let clear = answers
        .iter()
        .filter(|a| {
            a.lips
                .as_ref()
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .any(|face| face["box"][3].as_f64().is_some_and(|h| h >= CLEAR_FACE))
        })
        .count();
    if std::fs::create_dir_all(&cache).is_ok() {
        let _ = std::fs::write(&kept, json!({ "clear": clear }).to_string());
        prune(&cache, FACES_KEPT);
    }
    Some(clear)
}

/// The longest sound listened to only to know whether to offer lip sync.
const LISTEN_UP_TO: f64 = 90.0;

/// A layer beside the clip that says or sings something, from kept transcripts; with `unheard`,
/// the first short audio layer that nobody has listened to yet instead.
fn voice_layer<'a>(
    svc: &AgentService,
    doc: &'a Document,
    not: &str,
    clip: Option<&str>,
    unheard: bool,
) -> Option<&'a Layer> {
    let home = clip.and_then(|id| {
        doc.scenes
            .iter()
            .find(|s| s.layers.iter().any(|l| l.id == id))
    });
    let speaks = |l: &&Layer| {
        l.src != not
            && l.volume > 0.0
            && matches!(l.layer_type, LayerType::Audio | LayerType::Video)
            && crate::audio_measure::library_file(svc, l).is_some_and(|file| {
                match crate::transcripts::saved(&file, doc, None, &l.src, true) {
                    Some(kept) => !unheard && speaks_words(&kept),
                    None => {
                        unheard
                            && l.layer_type == LayerType::Audio
                            && (0.1..=LISTEN_UP_TO).contains(&l.media_source_duration)
                    }
                }
            })
    };
    match home {
        Some(scene) => scene.layers.iter().find(speaks),
        None => doc.scenes.iter().flat_map(|s| &s.layers).find(speaks),
    }
}

fn speaks_words(transcript: &kino_audio_plan::speech::Transcript) -> bool {
    transcript.words.iter().filter(|w| !w.unclear).count() >= 2
}

/// The layer lip_sync would work on: the one asked for, else the first that plays this file.
fn clip_layer<'a>(
    doc: &'a Document,
    codes: &AgentCodes,
    src: &str,
    asked: &str,
) -> Option<&'a Layer> {
    let id = RefResolver::new(doc, codes).resolve(asked, RefKind::Layer);
    doc.scenes
        .iter()
        .flat_map(|scene| &scene.layers)
        .find(|layer| match &id {
            Ok(id) => layer.id == *id,
            Err(_) => layer.layer_type == LayerType::Video && layer.src == src,
        })
}

/// The line `look {mode:"source"}` adds and its ready call (none while the file is no layer yet),
/// or None when lip sync does not apply: no other layer speaks, the clip is synced already, or no
/// clear face was found.
pub(crate) async fn lip_hint(
    svc: &AgentService,
    doc: &Document,
    codes: &AgentCodes,
    src: &str,
    asked: &str,
) -> Option<(String, Option<String>)> {
    let layer = clip_layer(doc, codes, src, asked);
    let id = layer.map(|l| l.id.as_str());
    if layer.is_some_and(|l| l.extra.contains_key("lipSync")) {
        return None;
    }
    let heard = voice_layer(svc, doc, src, id, false);
    let voice = heard.or_else(|| voice_layer(svc, doc, src, id, true))?;
    let media = kino_store::parse_media_source(src)
        .map(|s| s.id)
        .filter(|id| kino_store::is_valid_media_id(id))?;
    let clear = clear_faces(svc, &svc.media().media_path(&media)).await?;
    if clear * 2 < FACE_FRAMES {
        return None;
    }
    if heard.is_none() {
        // The transcript is kept with the file, so this listens once.
        let file = crate::audio_measure::library_file(svc, voice)?;
        let words = crate::transcripts::get(&file, doc, None, &voice.src).await;
        if !words.is_ok_and(|kept| speaks_words(&kept)) {
            return None;
        }
    }
    let voice = ref_name(&voice.id, codes);
    let call = id.map(|id| {
        let clip = ref_name(id, codes);
        format!("edit {{ops:[{{op:\"lip_sync\", layer:\"{clip}\", voice:\"{voice}\"}}]}}")
    });
    let first = if layer.is_some() {
        ""
    } else {
        "add it as a layer, then "
    };
    Some((
        format!(
            "lip sync: a clear face in {clear} of {FACE_FRAMES} frames and {voice} speaks: {first}lip_sync lines the mouth up with it (add character:true only for a drawn, animated or puppet character)"
        ),
        call,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kino_audio_plan::lip_sync::SpokenWord;

    #[test]
    fn a_clip_asked_for_by_its_file_is_named_by_the_layer_that_plays_it() {
        let mut doc = kino_schema::create_document();
        for (id, kind, src) in [
            ("reading", LayerType::Audio, "media:a"),
            ("other", LayerType::Video, "media:b"),
            ("face", LayerType::Video, "media:c"),
        ] {
            let mut layer = kino_schema::create_layer(kind);
            (layer.id, layer.src) = (id.into(), src.into());
            doc.scenes[0].layers.push(layer);
        }
        let codes = AgentCodes::default();
        let found = |src, asked| clip_layer(&doc, &codes, src, asked).map(|l| l.id.as_str());
        assert_eq!(found("media:c", "face.mp4"), Some("face"));
        assert_eq!(found("media:c", "face"), Some("face"));
        assert_eq!(found("media:d", "new.mp4"), None, "no layer, so no call");
    }

    #[test]
    fn the_strip_draws_a_row_for_now_and_one_for_before_under_the_voice() {
        let steps = 50;
        let frame = |shade: u8| RgbaFrameBuffer {
            width: 64,
            height: 36,
            data: [shade, shade, shade, 255].repeat(64 * 36),
        };
        let line = Line {
            words: vec![SpokenWord {
                text: "hello".into(),
                start: 1.0,
                end: 1.5,
            }],
            loud: vec![1.0; 200],
            from: 1.0,
            to: 3.0,
            said: String::new(),
        };
        let curve: MouthCurve = serde_json::from_value(json!({
            "fps": 25.0, "first": 0, "open": vec![0.5; steps], "raw": vec![0.5; steps],
            "named": false, "looks": vec![""; steps],
            "mouths": vec![[0.4, 0.4, 0.2, 0.2]; steps],
        }))
        .unwrap();
        let row = |name, ink, shade| Row {
            name,
            ink,
            shown: (0..steps).map(Some).collect(),
            frames: (0..steps.div_ceil(EVERY)).map(|_| frame(shade)).collect(),
        };
        let picture = draw(&Sheet {
            line: &line,
            voice: &line.steps(1.0, 0.04, steps),
            open: &curve.open,
            curve: &curve,
            rows: &[row("now", NOW, 200), row("before", BEFORE, 60)],
            from: 1.0,
            step: 0.04,
        })
        .unwrap();
        let shade = |x: u32, y: u32| picture.data[((y * picture.width + x) * 4) as usize];
        let tiles = WORDS + CURVE + 6;
        assert_eq!(shade(LEFT + 50, tiles + 30), 200);
        assert_eq!(shade(LEFT + 50, tiles + TILE + 4 + 30), 60);
        // 50 steps are 17 mouths: 14 on the first band, 3 on the next.
        assert_eq!(picture.height, 2 * (tiles + 2 * (TILE + 4) + 10));
    }
}
