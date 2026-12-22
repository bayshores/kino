//! Finding a moment in a film by words, with kino's local image model (SigLIP): one picture a
//! second, each kept as a vector beside the file, so the next words cost no decoding. The model
//! compares single pictures with the words: it finds who and what is there, not which way it moves.
//!
//! `library {topic:"footage", scan:"<an imported file>", want:"..."}` answers a file's best moments
//! (`find`); a scan of a found video ranks its shots with it (`look_through`, `nearness`).

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use kino_ml::embeddings::{SiglipEmbedder, SiglipModelPaths, decode_vector, dot, encode_vector};
use kino_ml::onnx::OnnxRuntimeManager;
use kino_store::MediaRecord;
use serde_json::{Value, json};

use crate::footage_finder::{call_text, clock_of, refuse, round_to, stamp};
use crate::local_models::{NotYet, PICTURES};
use crate::types::ServiceConfig;
use crate::{AgentError, AgentService, ToolResponse};

const SIDE: u32 = 224;
/// The most pictures of one file (about 2 KB kept for each): a longer film is looked at less often.
const PICTURES_MOST: f64 = 1200.0;
/// Pictures compared between two looks at the clock.
const BATCH: usize = 16;
/// Pictures between two saves.
const SAVE_EVERY: usize = 128;
const LOOKS_VERSION: u64 = 1;
/// How long one call looks before it answers with what it has.
const FIND_SECONDS: u64 = 45;
/// Moments a call answers, and the seconds between two of them at least.
const MOMENTS: usize = 6;
const APART_SECONDS: f64 = 4.0;
/// Standard deviations over the film's mean that make a match (`MATCH_LEAST`).
const MATCH_LEAST: f64 = 2.0;

/// The loaded model, kept while kino runs (loading it takes seconds).
static SIGLIP: Mutex<Option<SiglipEmbedder>> = Mutex::new(None);

/// The image model's files on this computer, where the library that runs it is here too.
fn model(data_dir: &Path) -> Option<SiglipModelPaths> {
    let whole = |p: &SiglipModelPaths| {
        p.vision_model.is_file() && p.text_model.is_file() && p.tokenizer.is_file()
    };
    let installed = || {
        (!cfg!(test))
            .then(SiglipModelPaths::discover_local)
            .flatten()
    };
    kino_ml::onnx::discover_onnx_dylib(&[data_dir.to_path_buf()])?;
    let folder = data_dir.join("models").join(PICTURES.folder);
    Some(SiglipModelPaths::from_dir(&folder))
        .filter(whole)
        .or_else(|| installed().filter(whole))
}

/// Whether the image model can run now.
pub(crate) fn here(data_dir: &Path) -> bool {
    model(data_dir).is_some()
}

/// Makes the image model ready, fetched on first use.
pub(crate) async fn ready(config: &ServiceConfig) -> Result<(), NotYet> {
    if here(&config.data_dir) {
        return Ok(());
    }
    crate::local_models::ready(&PICTURES, config).await
}

/// Why the image model did not run, and what helps.
pub(crate) fn why_not(not_yet: NotYet) -> String {
    match not_yet {
        NotYet::Fetching(mb) => format!(
            "Kino is fetching its image model ({mb} MB, once): send the same call again in a minute."
        ),
        NotYet::Off(why) | NotYet::Failed(why) => {
            let mut letters = why.chars();
            let first = letters.next().map(|c| c.to_uppercase().to_string());
            format!("{}{}.", first.unwrap_or_default(), letters.as_str())
        }
    }
}

fn with_model<T>(
    data_dir: &Path,
    work: impl FnOnce(&mut SiglipEmbedder) -> Result<T, kino_ml::MlError>,
) -> Result<T, String> {
    let mut slot = SIGLIP.lock().unwrap_or_else(|e| e.into_inner());
    let loaded = match slot.as_mut() {
        Some(loaded) => loaded,
        None => {
            let onnx = OnnxRuntimeManager::new().with_search_root(data_dir.to_path_buf());
            let files = model(data_dir).ok_or("Kino's image model is not on this computer.")?;
            slot.insert(SiglipEmbedder::new(onnx, files))
        }
    };
    work(loaded).map_err(|e| format!("Kino's image model did not run: {e}"))
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Kept {
    version: u64,
    step: f64,
    done: bool,
    pictures: Vec<String>,
}

/// A film's pictures as vectors: one every `step` seconds from its start.
pub(crate) struct Looks {
    pub(crate) step: f64,
    pub(crate) done: bool,
    pub(crate) pictures: Vec<Vec<f32>>,
}

/// The film's pictures as vectors, kept beside the file; past `until` it stops with those it has,
/// and the next call goes on from there. Blocking.
pub(crate) fn look_through(
    data_dir: &Path,
    file: &Path,
    duration: f64,
    until: Instant,
) -> Result<Looks, String> {
    let suffix = format!(".looks-v{LOOKS_VERSION}");
    let kept = crate::audio_measure::kept(file, &suffix)
        .and_then(|value| serde_json::from_value::<Kept>(value).ok())
        .filter(|kept| kept.version == LOOKS_VERSION);
    let mut kept = kept.unwrap_or_else(|| Kept {
        version: LOOKS_VERSION,
        step: (duration / PICTURES_MOST).max(1.0),
        done: false,
        pictures: Vec::new(),
    });
    if !kept.done {
        add_pictures(data_dir, file, &suffix, &mut kept, until)?;
    }
    let pictures = kept.pictures.iter().map(|text| decode_vector(text));
    Ok(Looks {
        step: kept.step,
        done: kept.done,
        pictures: pictures
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?,
    })
}

fn add_pictures(
    data_dir: &Path,
    file: &Path,
    suffix: &str,
    kept: &mut Kept,
    until: Instant,
) -> Result<(), String> {
    let mut command = crate::footage_take::ffmpeg_command();
    command
        .args(["-nostdin", "-threads", "2", "-ss"])
        .arg(format!("{:.3}", kept.pictures.len() as f64 * kept.step))
        .arg("-i")
        .arg(file)
        .args(["-map", "0:V:0", "-an", "-sn", "-dn", "-vf"])
        .arg(format!(
            "fps=1/{}:round=up,scale={SIDE}:{SIDE}:flags=bilinear,format=rgb24",
            kept.step
        ))
        .args(["-f", "rawvideo", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command
        .spawn()
        .map_err(|e| format!("FFmpeg did not start: {e}"))?;
    let mut stdout = child.stdout.take().ok_or("FFmpeg gave no picture")?;
    let mut saved = kept.pictures.len();
    let read = loop {
        let mut batch = Vec::with_capacity(BATCH);
        while batch.len() < BATCH {
            let mut frame = vec![0u8; (SIDE * SIDE * 3) as usize];
            if !crate::footage_measure::read_frame(&mut stdout, &mut frame) {
                break;
            }
            batch.extend(
                image::RgbImage::from_raw(SIDE, SIDE, frame).map(image::DynamicImage::from),
            );
        }
        match with_model(data_dir, |model| model.embed_images(&batch)) {
            Ok(vectors) => kept
                .pictures
                .extend(vectors.iter().map(|vector| encode_vector(vector))),
            Err(why) => break Err(why),
        }
        if batch.len() < BATCH {
            kept.done = true;
            break Ok(());
        }
        if Instant::now() >= until {
            break Ok(());
        }
        if kept.pictures.len() >= saved + SAVE_EVERY {
            crate::audio_measure::keep(file, suffix, kept);
            saved = kept.pictures.len();
        }
    };
    drop(stdout);
    let _ = child.kill();
    let _ = child.wait();
    read?;
    if kept.pictures.is_empty() {
        return Err("FFmpeg read no picture from the file.".into());
    }
    crate::audio_measure::keep(file, suffix, kept);
    Ok(())
}

/// How near each picture is to the words. Blocking.
pub(crate) fn nearness(data_dir: &Path, looks: &Looks, want: &str) -> Result<Vec<f64>, String> {
    let words = with_model(data_dir, |model| model.embed_texts(&[want]))?;
    let words = words.first().ok_or("the words gave no vector")?;
    Ok(looks
        .pictures
        .iter()
        .map(|picture| f64::from(dot(picture, words)))
        .collect())
}

/// Each value's standard deviations over the mean; None with too few to compare.
pub(crate) fn over_mean(values: &[f64]) -> Option<Vec<f64>> {
    let n = values.len() as f64;
    let mean = values.iter().sum::<f64>() / n;
    let spread = (values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n).sqrt();
    (values.len() >= 3 && spread > 1e-9)
        .then(|| values.iter().map(|v| (v - mean) / spread).collect())
}

/// What the best of `count` must reach to be a match: the best of many is far out by chance alone
/// (`matchBar`).
pub(crate) fn match_bar(count: usize) -> f64 {
    let n = count as f64;
    if count < 3 {
        return f64::INFINITY;
    }
    MATCH_LEAST
        .max((2.0 * n.ln()).sqrt())
        .min(0.9 * (n - 1.0).sqrt())
}

/// What a film's best picture must reach: pictures nearer than two moments can be are one chance,
/// not many, since they show the same thing.
fn film_bar(pictures: usize, step: f64) -> f64 {
    match_bar((pictures as f64 * step / APART_SECONDS.max(step)).ceil() as usize)
}

/// The film's best moments, best first: (seconds, standard deviations over the film's mean).
/// None when every picture is as near as the next.
fn best_moments(near: &[f64], step: f64) -> Vec<(f64, f64)> {
    let Some(over) = over_mean(near) else {
        return Vec::new();
    };
    let mut order: Vec<usize> = (0..near.len()).collect();
    order.sort_by(|a, b| over[*b].total_cmp(&over[*a]).then(a.cmp(b)));
    let mut found: Vec<(f64, f64)> = Vec::new();
    for index in order {
        let at = index as f64 * step;
        if found.iter().all(|(t, _)| (t - at).abs() >= APART_SECONDS) {
            found.push((at, over[index]));
        }
        if found.len() == MOMENTS {
            break;
        }
    }
    found
}

/// The moments of an imported video that look most like the words. `repeat` is the same call.
pub(crate) async fn find(
    svc: &AgentService,
    record: &MediaRecord,
    want: &str,
    repeat: String,
) -> Result<ToolResponse, AgentError> {
    let number = |key: &str| record.extra.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    let name = record.name.clone().unwrap_or_else(|| record.id.clone());
    let source = |times: Option<Vec<f64>>| {
        let mut fields = vec![("mode", json!("source")), ("layer", json!(name))];
        fields.extend(times.map(|times| ("times", json!(times))));
        call_text("look", &fields)
    };
    let duration = number("duration");
    let video = record
        .mime
        .as_deref()
        .unwrap_or_default()
        .starts_with("video/");
    if !video || duration <= 0.0 {
        let why = format!("{name} is not a video, so it has no moments to find.");
        return Ok(refuse("bad_input", why, Some(source(None))));
    }
    let file = svc.media().media_path(&record.id);
    if let Some(why) = crate::footage_measure::too_big(&file, (number("width"), number("height"))) {
        return Ok(refuse("too_big", why, Some(source(None))));
    }
    let data_dir = svc.config().data_dir.clone();
    let words = want.to_string();
    let looked = match ready(svc.config()).await {
        Err(not_yet) => Err(why_not(not_yet)),
        Ok(()) => tokio::task::spawn_blocking(move || {
            let until = Instant::now() + Duration::from_secs(FIND_SECONDS);
            let looks = look_through(&data_dir, &file, duration, until)?;
            let near = nearness(&data_dir, &looks, &words)?;
            Ok::<_, String>((looks.step, looks.done, near))
        })
        .await
        .map_err(|e| AgentError::Internal(e.to_string()))?,
    };
    let (step, done, near) = match looked {
        Ok(looked) => looked,
        Err(why) => {
            return Ok(refuse(
                "unavailable",
                format!(
                    "\"{want}\" was not looked for in {name}. {why} Until then: its pictures across the whole film, then times:[...] closer in."
                ),
                Some(source(None)),
            ));
        }
    };
    let found = best_moments(&near, step);
    let bar = film_bar(near.len(), step);
    let clear = found.first().is_some_and(|(_, over)| *over >= bar);
    let every = if step > 1.0 {
        format!("one every {step:.1} s")
    } else {
        "one a second".to_string()
    };
    let seen = near.len() as f64 * step;
    let mut lines = vec![format!(
        "{name} · {} pictures ({every}) of {} compared with \"{want}\"; best moments (file time, how far above the film's mean):",
        near.len(),
        clock_of(duration)
    )];
    if !done {
        lines.push(format!(
            "Not finished: looked up to {}. Send the same call again: it goes on from there.",
            clock_of(seen)
        ));
    }
    for (n, (at, over)) in found.iter().enumerate() {
        lines.push(format!(
            "{}. {} ({at:.1} s) match {over:+.1}",
            n + 1,
            stamp(*at)
        ));
    }
    if found.is_empty() {
        lines.push("None: every picture is as near to the words as the next.".into());
    } else if !clear {
        lines.push(format!(
            "No clear match (one needs {bar:+.1}): these are only the closest."
        ));
    }
    lines.push("Each is one still picture: the model reads who and what is in it, not which way it moves. Look at the pictures around each to see the movement.".into());
    let around: Vec<f64> = found
        .iter()
        .flat_map(|(at, _)| [at - 0.5, *at, at + 0.5, at + 1.0])
        .filter(|t| (0.0..duration).contains(t))
        .map(|t| round_to(t, 3))
        .collect();
    let rows: Vec<Value> = found
        .iter()
        .map(|(at, over)| json!({ "t": round_to(*at, 3), "match": round_to(*over, 1) }))
        .collect();
    let see = source((!around.is_empty()).then_some(around));
    if !done && !found.is_empty() {
        lines.push(format!("See these: {see}"));
    }
    let data = json!({ "file": record.id, "moments": rows, "matchShown": clear, "done": done });
    Ok(ToolResponse::ok(data, lines.join("\n")).with_next(if done { see } else { repeat }))
}

/// Each shot's nearness to the words: the nearest picture inside it (None: none falls in it).
pub(crate) fn shots_near(near: &[f64], step: f64, shots: &[(f64, f64)]) -> Vec<Option<f64>> {
    let pictures = || near.iter().enumerate().map(|(i, v)| (i as f64 * step, *v));
    shots
        .iter()
        .map(|(start, end)| {
            pictures()
                .filter(|(at, _)| at >= start && at < end)
                .map(|(_, value)| value)
                .max_by(f64::total_cmp)
        })
        .collect()
}

/// A downloaded stretch: its file, length and shots.
pub(crate) type FilmShots = (PathBuf, f64, Vec<(f64, f64)>);

/// Every downloaded stretch's shots compared with the words; None when time ran out first.
pub(crate) fn compare_films(
    data_dir: &Path,
    films: &[FilmShots],
    want: &str,
    until: Instant,
) -> Result<Option<Vec<Vec<Option<f64>>>>, String> {
    let mut all = Vec::new();
    for (file, duration, shots) in films {
        let looks = look_through(data_dir, file, *duration, until)?;
        if !looks.done {
            return Ok(None);
        }
        let near = nearness(data_dir, &looks, want)?;
        all.push(shots_near(&near, looks.step, shots));
    }
    Ok(Some(all))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_best_moments_stand_apart_and_a_match_must_beat_chance() {
        let mut near = vec![0.1; 600];
        for (at, value) in [(200, 0.5), (201, 0.6), (420, 0.4)] {
            near[at] = value;
        }
        let found = best_moments(&near, 1.0);
        assert_eq!((found[0].0, found[1].0), (201.0, 420.0));
        assert!((match_bar(600) - 3.577).abs() < 0.001);
        // A 20 s stretch of a 15 minute film is a match, though none of its pictures is alone.
        let mut long = vec![0.1; 888];
        long[500..520].fill(0.3);
        long[519] = 0.302;
        let best = best_moments(&long, 1.0)[0];
        assert!(best.0 == 519.0 && best.1 > film_bar(888, 1.0), "{best:?}");
        assert!(best_moments(&[0.1; 50], 1.0).is_empty());
        // A shot takes its nearest picture; one between two pictures has none.
        assert_eq!(
            shots_near(&near, 1.0, &[(199.5, 203.0), (300.1, 300.9)]),
            [Some(0.6), None]
        );
    }
}
