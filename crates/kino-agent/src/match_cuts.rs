//! `look {mode:"source", pairs:true}`: the pairs of moments in the project's clips where one shot
//! carries into the next, as a picture (the frame out, the frame in after its correction, and the
//! two laid over each other) with a ready `match_cut` call each. The comparison itself is math in
//! `kino_blocks::match_cut`; this file measures the clips and draws the answer.
//!
//! How a clip is measured:
//!   1. FFmpeg decodes it at 4 frames a second, at most 384 pixels on the long side, the first
//!      two minutes of a long clip.
//!   2. kino works out each frame's light, color and edge layout, and where a new shot starts.
//!   3. The kino-measure helper (Apple Vision) gives the largest subject's outline and the
//!      movement between frames.
//!
//! The measure is kept in the data folder's `match-cuts`, keyed by the file's path, size and
//! modified time; the oldest go when the folder passes its limits.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use kino_blocks::match_cut::{
    ClipMoments, Correction, Match, Moment, Movement, Pair, Reason, Subject, best_pairs,
    direction_word, lines_of, movement_of,
};
use kino_platform::helpers::{MeasureHelper, MeasureJobs};
use kino_render_gpu::ffmpeg_pipe::RgbaFrameBuffer;
use kino_render_gpu::look::{LookCanvas, render_single_frame};
use kino_render_gpu::{CompositorFrameRenderer, RenderFrameOptions};
use kino_schema::{Document, LayerType, Scene};
use kino_store::{AgentCodes, AgentState, MediaRecord, media_allowed_in};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::AgentService;
use crate::cutout_op::base_name;
use crate::footage_measure::{
    HelperRuns, ONE_AT_A_TIME, error_tail, ffmpeg, measure_helper, measure_size, read_frame,
    too_big,
};
use crate::look::cache_picture;
use crate::look_plan::sec;
use crate::refs::ref_name;
use crate::stage_media::StageMedia;
use crate::types::{AgentError, ToolResponse};

/// Goes up when what is measured changes, so kept measures are made again.
const MEASURE_VERSION: u64 = 1;
const FPS: f64 = 4.0;
const SIDE: f64 = 384.0;
/// The most of a clip that is measured, in seconds.
const MEASURE_MOST: f64 = 120.0;
/// After this long, a look measures no further clip and says which are left.
const CALL_MOST: Duration = Duration::from_secs(40);
/// Kept measures: files and bytes.
const KEEP_FILES: usize = 300;
const KEEP_BYTES: u64 = 64 * 1024 * 1024;
/// The pairs one look shows.
const PAIRS_MOST: usize = 6;
/// The size a picture of the answer fits in, and the text above each row.
const TILE: (f64, f64) = (344.0, 194.0);
const ROW_TEXT: u32 = 22;
const GAP: u32 = 4;
const WHITE: [u8; 4] = [0xff, 0xff, 0xff, 0xff];
/// Where the pairs are kept in the project's agent state.
pub(crate) const STATE_KEY: &str = "matchCuts";

/// What was measured of one clip.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Measured {
    pub aspect: f64,
    pub moments: Vec<Moment>,
    /// What could not be measured, in plain words.
    #[serde(default)]
    pub missing: Vec<String>,
}

impl Measured {
    pub(crate) fn clip(&self) -> ClipMoments {
        ClipMoments {
            aspect: self.aspect,
            moments: self.moments.clone(),
        }
    }
}

/// A project video as the pairs name it.
#[derive(Debug, Clone)]
pub(crate) struct Footage {
    pub src: String,
    pub name: String,
    pub file: PathBuf,
    pub size: (f64, f64),
    pub duration: f64,
}

impl Footage {
    pub(crate) fn of(svc: &AgentService, record: &MediaRecord) -> Option<Self> {
        let number = |key: &str| {
            let value = record.extra.get(key).and_then(Value::as_f64);
            value.filter(|v| *v > 0.0)
        };
        record
            .mime
            .as_deref()?
            .starts_with("video/")
            .then_some(())?;
        Some(Self {
            src: record.src.clone()?,
            name: record.name.clone().unwrap_or_else(|| record.id.clone()),
            file: svc.media().media_path(&record.id),
            size: (number("width")?, number("height")?),
            duration: number("duration")?,
        })
    }

    /// The name without its ending, as layers are called.
    pub(crate) fn short(&self) -> &str {
        let stem = Path::new(&self.name).file_stem().and_then(|s| s.to_str());
        stem.unwrap_or(&self.name)
    }
}

/// The moments of a clip, kept from an earlier measure or measured now.
pub(crate) async fn measured(svc: &AgentService, clip: &Footage) -> Result<Measured, String> {
    let dir = svc.config().data_dir.join("match-cuts");
    let stamp = crate::file_cache::file_stamp(&clip.file);
    let key = crate::file_cache::cache_key(&json!([
        MEASURE_VERSION,
        clip.file.to_string_lossy(),
        stamp.0,
        stamp.1.to_string()
    ]));
    let kept = dir.join(format!("{key}.json"));
    let read = || {
        let bytes = std::fs::read(&kept).ok()?;
        serde_json::from_slice::<Measured>(&bytes).ok()
    };
    if let Some(found) = read() {
        return Ok(found);
    }
    if let Some(refused) = too_big(&clip.file, clip.size) {
        return Err(refused);
    }
    let _one = ONE_AT_A_TIME.lock().await;
    if let Some(found) = read() {
        return Ok(found);
    }
    let helper = measure_helper(svc.config().repo_root.clone()).await;
    let handle = tokio::runtime::Handle::current();
    let (file, size) = (clip.file.clone(), clip.size);
    let made = tokio::task::spawn_blocking(move || {
        let (helper, able) = helper.unzip();
        let shape = able.is_some_and(|able| able.shape);
        measure(&file, size, helper.as_ref(), shape, &handle)
    })
    .await
    .map_err(|e| format!("the measure stopped: {e}"))??;
    // A measure without Apple Vision is quick and may be fuller next time, so it is not kept.
    if made.missing.is_empty()
        && std::fs::create_dir_all(&dir).is_ok()
        && let Ok(bytes) = serde_json::to_vec(&made)
        && std::fs::write(&kept, bytes).is_ok()
    {
        crate::footage_words::prune(&dir, KEEP_FILES, KEEP_BYTES);
    }
    Ok(made)
}

/// One frame's own numbers: light, color, edge layout and a tiny gray copy to find new shots.
struct Seen {
    light: f64,
    color: [f64; 3],
    lines: Vec<u8>,
    small: Vec<f64>,
}

fn see(frame: &[u8], (w, h): (usize, usize)) -> Seen {
    let mut gray = Vec::with_capacity(w * h);
    let mut color = [0.0f64; 3];
    for pixel in frame.as_chunks::<4>().0 {
        let (b, g, r) = (
            f64::from(pixel[0]),
            f64::from(pixel[1]),
            f64::from(pixel[2]),
        );
        color[0] += r;
        color[1] += g;
        color[2] += b;
        gray.push((0.114 * b + 0.587 * g + 0.299 * r) as u8);
    }
    let count = (w * h) as f64 * 255.0;
    let light = gray.iter().map(|v| f64::from(*v)).sum::<f64>() / count;
    let small = (0..h)
        .step_by(12)
        .flat_map(|y| (0..w).step_by(12).map(move |x| y * w + x))
        .map(|at| f64::from(gray[at]) / 255.0)
        .collect();
    Seen {
        light: round(light),
        color: color.map(|v| round(v / count)),
        lines: lines_of(&gray, w, h),
        small,
    }
}

fn round(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

/// Whether a new shot starts at each frame: a jump far above the changes around it.
fn new_shots(seen: &[Seen]) -> Vec<bool> {
    let change: Vec<f64> = seen
        .iter()
        .enumerate()
        .map(|(i, now)| {
            let Some(before) = i.checked_sub(1).map(|b| &seen[b]) else {
                return 0.0;
            };
            let sum: f64 = now
                .small
                .iter()
                .zip(&before.small)
                .map(|(a, b)| (a - b).abs())
                .sum();
            sum / now.small.len().max(1) as f64
        })
        .collect();
    (0..seen.len())
        .map(|i| {
            let mut around: Vec<f64> = (i.saturating_sub(4)..(i + 5).min(seen.len()))
                .filter(|j| *j != i && *j > 0)
                .map(|j| change[j])
                .collect();
            around.sort_by(f64::total_cmp);
            let usual = around.get(around.len() / 2).copied().unwrap_or(0.0);
            change[i] > 0.08 && change[i] > usual * 2.5
        })
        .collect()
}

/// The helper's outline as a subject; None when the picture has none.
fn subject_of(shape: &Value) -> Option<Subject> {
    let rect: Vec<f64> = shape["box"]
        .as_array()?
        .iter()
        .filter_map(Value::as_f64)
        .collect();
    let columns = shape["cols"].as_u64()? as usize;
    let digits: Vec<u64> = shape["bits"]
        .as_str()?
        .chars()
        .filter_map(|c| c.to_digit(16).map(u64::from))
        .collect();
    let rows = digits
        .chunks(columns / 4)
        .map(|row| row.iter().fold(0, |bits, digit| bits << 4 | digit))
        .collect();
    Some(Subject {
        rect: rect.try_into().ok()?,
        rows,
    })
}

/// The movement a flow grid shows, in shares of the picture a second.
fn movement(flow: &Value, (w, h): (usize, usize), subject: Option<&Subject>) -> Option<Movement> {
    let side = |key: &str| flow[key].as_u64().map(|v| v as usize);
    let arrows = |key: &str, length: usize| -> Option<Vec<f64>> {
        let scale = FPS / length as f64;
        let list = flow[key].as_array()?;
        Some(
            list.iter()
                .map(|v| v.as_f64().unwrap_or(0.0) * scale)
                .collect(),
        )
    };
    let grid = (side("cols")?, side("rows")?);
    let mut found = movement_of(grid, &arrows("u", w)?, &arrows("v", h)?, subject)?;
    found.camera = found.camera.map(round);
    found.subject = found.subject.map(|v| v.map(round));
    Some(found)
}

fn measure(
    file: &Path,
    size: (f64, f64),
    helper: Option<&MeasureHelper>,
    shape: bool,
    handle: &tokio::runtime::Handle,
) -> Result<Measured, String> {
    let (w, h) = measure_size(size.0, size.1, SIDE);
    let mut child = Command::new(ffmpeg())
        .args(["-hide_banner", "-nostdin", "-v", "error", "-threads", "2"])
        .args(["-t", &MEASURE_MOST.to_string(), "-i"])
        .arg(file)
        .args(["-map", "0:V:0", "-an", "-sn", "-dn", "-vf"])
        // round=up: the frame on screen at each moment, never one from after it.
        .arg(format!(
            "fps={FPS}:round=up,scale={w}:{h}:flags=area,format=bgra"
        ))
        .args(["-f", "rawvideo", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("FFmpeg did not start: {e}"))?;
    let tail = error_tail(&mut child);
    let mut stdout = child.stdout.take().ok_or("FFmpeg gave no picture")?;
    let mut runs = helper.map(|helper| HelperRuns::new(helper, handle, (w, h)));
    let mut seen: Vec<Seen> = Vec::new();
    let mut frame = vec![0u8; w * h * 4];
    while read_frame(&mut stdout, &mut frame) {
        if let Some(runs) = runs.as_mut() {
            let flow = if seen.is_empty() {
                0
            } else {
                MeasureJobs::FLOW
            };
            let outline = if shape { MeasureJobs::SHAPE } else { 0 };
            runs.send(flow | outline, frame.clone());
        }
        seen.push(see(&frame, (w, h)));
    }
    drop(stdout);
    let status = child.wait().map_err(|e| e.to_string())?;
    let problem = tail.join().unwrap_or_default();
    if seen.is_empty() {
        return Err(format!(
            "FFmpeg could not decode the video ({status}): {problem}"
        ));
    }
    let mut missing = Vec::new();
    let answers = match runs.as_mut() {
        Some(runs) => {
            runs.flush();
            missing.extend(runs.error.take());
            std::mem::take(&mut runs.answers)
        }
        None => Vec::new(),
    };
    if helper.is_none() {
        missing.push("subjects and movement (the kino-measure helper is not here)".into());
    } else if !shape {
        missing.push("subjects (they need macOS 14 or later and kino's own helper)".into());
    }
    Ok(Measured {
        aspect: size.0 / size.1,
        moments: moments(&seen, &answers, (w, h)),
        missing,
    })
}

/// The moments of a clip from its frames and the helper's answers. Black and blank frames are
/// left out, and no movement is read across a new shot.
fn moments(seen: &[Seen], answers: &[Value], size: (usize, usize)) -> Vec<Moment> {
    let cuts = new_shots(seen);
    let subjects: Vec<Option<Subject>> = (0..seen.len())
        .map(|i| answers.get(i).and_then(|a| subject_of(&a["shape"])))
        .collect();
    let mut out = Vec::with_capacity(seen.len());
    for (i, now) in seen.iter().enumerate() {
        let start = (0..=i).rev().find(|j| cuts[*j]).unwrap_or(0);
        let end = (i + 1..seen.len()).find(|j| cuts[*j]).unwrap_or(seen.len());
        if now.light < 0.03 || now.lines.iter().all(|v| *v < 2) {
            continue;
        }
        let subject = subjects[i].as_ref();
        let moved = |at: usize| movement(&answers.get(at)?["flow"], size, subject);
        out.push(Moment {
            t: i as f64 / FPS,
            subject: subjects[i].clone(),
            lines: now.lines.clone(),
            before: (i > start).then(|| moved(i)).flatten(),
            after: (i + 1 < end).then(|| moved(i + 1)).flatten(),
            light: now.light,
            color: now.color,
            // The next shot starts somewhere between the last frame seen and the one after it.
            room: [
                (i - start) as f64 / FPS,
                (end - i - usize::from(end < seen.len())) as f64 / FPS,
            ],
        });
    }
    out
}

/// The reason in a few plain words. `way` is how the outgoing shot moves.
pub(crate) fn reason_words(found: &Match, way: Option<&str>) -> String {
    if found.score < 0.05 {
        return "nothing measured carries over".into();
    }
    match found.reason {
        Reason::Outline => "the same outline in the same place".into(),
        Reason::Place => "the subject keeps its place and size".into(),
        Reason::Movement => format!("both move {}", way.unwrap_or("the same way")),
        Reason::Lines => "the lines of the two pictures meet".into(),
    }
}

/// The numbers beside a pair.
pub(crate) fn numbers(found: &Match) -> String {
    format!(
        "score {:.2} (outline {:.2}, place {:.2}, movement {:.2}, lines {:.2})",
        found.score, found.outline, found.place, found.movement, found.lines
    )
}

/// The correction in words, or that none is needed.
pub(crate) fn correction_words(fix: &Correction) -> String {
    if !fix.is_needed() {
        return "no correction".into();
    }
    let mut parts = vec![format!("zoom {:.2}x", fix.zoom)];
    for (axis, ways) in [["left", "right"], ["up", "down"]].iter().enumerate() {
        let share = (fix.shift[axis] * 100.0).round();
        if share != 0.0 {
            parts.push(format!(
                "{}% {}",
                share.abs(),
                ways[usize::from(share > 0.0)]
            ));
        }
    }
    parts.join(", ")
}

/// Which way the outgoing side of a pair moves: its subject, else its camera.
pub(crate) fn way_of(moment: &Moment) -> Option<&'static str> {
    let moved = moment.before?;
    Some(direction_word(moved.subject.unwrap_or(moved.camera)))
}

/// Whether a video can be in a pair: small enough to be measured, and not a cut-out or steady
/// copy kino made of another video in `names`, which would only match its own source.
pub(crate) fn can_pair(name: &str, size: (f64, f64), names: &[&str]) -> bool {
    too_big(Path::new(name), size).is_none() && !is_copy(name, names)
}

fn is_copy(name: &str, names: &[&str]) -> bool {
    let base = base_name(name);
    ["subject", "silhouette", "matte", "steady"]
        .iter()
        .filter_map(|made| base.strip_suffix(&format!(" ({made})")))
        .any(|source| names.iter().any(|other| base_name(other) == source))
}

/// The videos the pairs come from: this project's own, each file once, without the copies kino
/// made of them.
fn footage(
    svc: &AgentService,
    project_id: &str,
    doc: &Document,
) -> Result<Vec<Footage>, AgentError> {
    let used: Vec<&str> = doc
        .scenes
        .iter()
        .flat_map(|scene| &scene.layers)
        .filter(|layer| layer.layer_type == LayerType::Video)
        .map(|layer| layer.src.as_str())
        .collect();
    let mut clips: Vec<Footage> = svc
        .media()
        .read_all_records()?
        .iter()
        .filter(|record| {
            media_allowed_in(record, project_id)
                || record.src.as_deref().is_some_and(|src| used.contains(&src))
        })
        .filter_map(|record| Footage::of(svc, record))
        .collect();
    let names: Vec<String> = clips.iter().map(|clip| clip.name.clone()).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    clips.retain(|clip| !is_copy(&clip.name, &names));
    clips.sort_by_key(|clip| clip.name.to_lowercase());
    Ok(clips)
}

/// The answer to `look {mode:"source", pairs:true}`.
pub(crate) async fn look_pairs(
    svc: &AgentService,
    project_id: &str,
    rev: u64,
    doc: &Document,
    scene: &Scene,
    codes: &AgentCodes,
) -> Result<ToolResponse, AgentError> {
    let clips = footage(svc, project_id, doc)?;
    if clips.len() < 2 {
        return Err(AgentError::InvalidInput(
            "Matching cuts need two or more videos in this project: project {action:\"import\", file} brings one in.".into(),
        ));
    }
    let started = Instant::now();
    let (mut ready, mut waiting, mut notes) = (Vec::new(), Vec::new(), Vec::new());
    for clip in clips {
        if started.elapsed() > CALL_MOST {
            waiting.push(clip.name);
            continue;
        }
        match measured(svc, &clip).await {
            Ok(found) => {
                for missing in &found.missing {
                    let note = format!("Not measured: {missing}.");
                    if !notes.contains(&note) {
                        notes.push(note);
                    }
                }
                ready.push((clip, found));
            }
            Err(why) => notes.push(format!("{} was left out: {why}.", clip.name)),
        }
    }
    let long: Vec<&str> = ready
        .iter()
        .filter(|(clip, _)| clip.duration > MEASURE_MOST)
        .map(|(clip, _)| clip.name.as_str())
        .collect();
    if !long.is_empty() {
        notes.push(format!(
            "Only the first {MEASURE_MOST} s were read of {}.",
            long.join(", ")
        ));
    }
    if !waiting.is_empty() {
        notes.push(format!(
            "Not measured yet: {}. The same look again goes on with them.",
            waiting.join(", ")
        ));
    }
    let shape = (scene.width, scene.height);
    let media = StageMedia::new(svc.media());
    let (ready, pairs, page) = tokio::task::spawn_blocking(move || {
        let moments: Vec<ClipMoments> = ready.iter().map(|(_, found)| found.clip()).collect();
        let pairs = best_pairs(&moments, shape.0 / shape.1, PAIRS_MOST);
        let page = match pairs.is_empty() {
            true => None,
            false => Some(draw_pairs(&media, &ready, &pairs, shape)?),
        };
        Ok::<_, AgentError>((ready, pairs, page))
    })
    .await
    .map_err(|e| AgentError::Internal(format!("the comparison stopped: {e}")))??;
    let Some(page) = page else {
        let mut text = vec![match ready.len() {
            0 | 1 => "No matching cut yet: it takes two clips that could be measured.".to_string(),
            many => format!(
                "No matching cut in {many} clips: no two moments share an outline, a place or a movement well enough. Cut on the beat or on the action instead."
            ),
        }];
        text.extend(notes);
        return Ok(ToolResponse::ok(
            json!({ "mode": "source", "rev": rev, "pairs": [] }),
            text.join("\n"),
        ));
    };
    let path = cache_picture(&svc.config().data_dir, project_id, "pairs", rev, &page)?;
    let mut lines = vec![format!(
        "matching cuts: {} from {} clips, the best first. Each row: the last frame out, the first frame in as corrected, and the two over each other.",
        pairs.len(),
        ready.len()
    )];
    let mut saved = Vec::new();
    for (index, pair) in pairs.iter().enumerate() {
        let (from, to) = sides(&ready, pair);
        let code = format!("C{}", index + 1);
        lines.push(format!(
            "{code} {} {} s to {} {} s: {} · {} · {}",
            from.0.name,
            sec(from.1.t),
            to.0.name,
            sec(to.1.t),
            reason_words(&pair.found, way_of(from.1)),
            correction_words(&pair.found.correction),
            numbers(&pair.found),
        ));
        let side = |(clip, moment): (&Footage, &Moment)| json!({ "src": clip.src, "name": clip.name, "t": moment.t, "room": moment.room });
        saved.push(json!({
            "code": code, "from": side(from), "to": side(to), "match": pair.found,
            "why": reason_words(&pair.found, way_of(from.1)),
        }));
    }
    lines.push(
        "Make one: match_cut {pair, at} (at: the scene second or cue the cut lands on).".into(),
    );
    lines.extend(notes);
    let kept = json!(saved);
    svc.agent_state()
        .update(project_id, |draft| {
            draft.extra.insert(STATE_KEY.to_string(), kept);
        })
        .await?;
    let at = crate::match_cut_op::next_cut(doc, scene, sides(&ready, &pairs[0]).0.1.room[0]);
    let mut op = json!({ "op": "match_cut", "pair": "C1", "at": at });
    if doc.scenes.len() > 1 {
        op["scene"] = json!(ref_name(&scene.id, codes));
    }
    Ok(ToolResponse::ok(
        json!({ "mode": "source", "rev": rev, "path": path, "pairs": saved }),
        lines.join("\n"),
    )
    .with_next(format!("edit {}", json!({ "ops": [op] }))))
}

type Side<'a> = (&'a Footage, &'a Moment);

fn sides<'a>(ready: &'a [(Footage, Measured)], pair: &Pair) -> (Side<'a>, Side<'a>) {
    let side = |(clip, moment): (usize, usize)| {
        let (footage, found) = &ready[clip];
        (footage, &found.moments[moment])
    };
    (side(pair.from), side(pair.to))
}

/// A pair saved by the last look, by its code.
pub(crate) fn saved_pair(state: &AgentState, code: &str) -> Result<Value, String> {
    let pairs = state.extra.get(STATE_KEY).and_then(Value::as_array);
    let Some(pairs) = pairs.filter(|p| !p.is_empty()) else {
        return Err("No matching cuts are saved yet: look {mode:\"source\", pairs:true} finds and names them (C1 to C6).".into());
    };
    let named = |pair: &&Value| pair["code"].as_str() == Some(&code.trim().to_uppercase());
    pairs.iter().find(named).cloned().ok_or_else(|| {
        let codes: Vec<&str> = pairs.iter().filter_map(|p| p["code"].as_str()).collect();
        format!("No matching cut \"{code}\". Saved: {}.", codes.join(", "))
    })
}

/// The box a clip fills the frame with, enlarged and shifted by a correction: x, y, width, height.
pub(crate) fn filled_box(clip: (f64, f64), frame: (f64, f64), fix: &Correction) -> [f64; 4] {
    let scale = (frame.0 / clip.0).max(frame.1 / clip.1) * fix.zoom;
    let (width, height) = (clip.0 * scale, clip.1 * scale);
    [
        (frame.0 - width) / 2.0 + fix.shift[0] * frame.0,
        (frame.1 - height) / 2.0 + fix.shift[1] * frame.1,
        width,
        height,
    ]
}

/// One moment of a clip as the cut shows it.
fn draw(
    media: &StageMedia,
    (clip, t): (&Footage, f64),
    fix: &Correction,
    frame: (f64, f64),
    edge: u32,
) -> Result<RgbaFrameBuffer, AgentError> {
    let mut layer = kino_schema::create_layer(LayerType::Video);
    [layer.x, layer.y, layer.width, layer.height] = filled_box(clip.size, frame, fix);
    layer.src.clone_from(&clip.src);
    layer.media_source_duration = clip.duration;
    layer.volume = 0.0;
    let mut doc = kino_schema::create_document();
    let scene = &mut doc.scenes[0];
    (scene.width, scene.height) = frame;
    scene.duration = clip.duration;
    scene.layers = vec![layer];
    let id = scene.id.clone();
    let mut compositor = media.compositor(&doc)?;
    let options = RenderFrameOptions::default();
    let mut renderer =
        CompositorFrameRenderer::new(&mut compositor, &doc, id, options, Some(media));
    Ok(render_single_frame(
        &mut renderer,
        t,
        frame.0,
        frame.1,
        edge,
    )?)
}

/// The two frames half and half.
fn over(a: &RgbaFrameBuffer, b: &RgbaFrameBuffer) -> RgbaFrameBuffer {
    let mix = |(x, y): (&u8, &u8)| (u16::from(*x) + u16::from(*y)).div_ceil(2) as u8;
    RgbaFrameBuffer {
        width: a.width,
        height: a.height,
        data: a.data.iter().zip(&b.data).map(mix).collect(),
    }
}

/// One row a pair: out, in as corrected, both.
fn draw_pairs(
    media: &StageMedia,
    ready: &[(Footage, Measured)],
    pairs: &[Pair],
    frame: (f64, f64),
) -> Result<RgbaFrameBuffer, AgentError> {
    let scale = (TILE.0 / frame.0).min(TILE.1 / frame.1);
    let edge = (frame.0.max(frame.1) * scale).round() as u32;
    let mut rows = Vec::new();
    for (index, pair) in pairs.iter().enumerate() {
        let (from, to) = sides(ready, pair);
        let out = draw(media, (from.0, from.1.t), &Correction::NONE, frame, edge)?;
        let into = draw(media, (to.0, to.1.t), &pair.found.correction, frame, edge)?;
        let both = over(&out, &into);
        let title = format!(
            "C{} {} {}s to {} {}s: {}",
            index + 1,
            from.0.short(),
            sec(from.1.t),
            to.0.short(),
            sec(to.1.t),
            reason_words(&pair.found, way_of(from.1)),
        );
        rows.push((title, [out, into, both]));
    }
    let (w, h) = (rows[0].1[0].width, rows[0].1[0].height);
    let width = (w * 3 + GAP * 2).max(640);
    let mut canvas = LookCanvas::dark(width, (h + ROW_TEXT) * rows.len() as u32)?;
    for (index, (title, frames)) in rows.iter().enumerate() {
        let top = index as u32 * (h + ROW_TEXT);
        let size = if LookCanvas::measure_text(title, 2) + 8 <= width {
            2
        } else {
            1
        };
        canvas.draw_text(title, 4, top as i32 + 4, size, WHITE);
        for (column, frame) in frames.iter().enumerate() {
            let x = column as u32 * (w + GAP);
            canvas.draw_rgba(frame, None, x as i32, (top + ROW_TEXT) as i32, w, h)?;
        }
    }
    Ok(canvas.into_rgba())
}

#[cfg(test)]
mod call_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_helper_outline_becomes_rows_of_cells() {
        let mut bits = "0".repeat(12 * 27);
        bits.replace_range(12..14, "8f");
        let shape = json!({ "cols": 48, "rows": 27, "box": [0.1, 0.2, 0.3, 0.4], "bits": bits });
        let subject = subject_of(&shape).expect("an outline");
        assert_eq!(subject.rows.len(), 27);
        assert_eq!(subject.rows[1], 0x8f << 40);
        assert_eq!(subject_of(&Value::Null), None);
    }

    #[test]
    fn a_copy_kino_made_is_not_paired_with_its_source() {
        let names = ["run.mp4", "run (subject).webm", "take (steady).mp4"];
        let fits = |name: &str, side: f64| can_pair(name, (side, 720.0), &names);
        assert!(fits("run.mp4", 1280.0));
        assert!(!fits("run (subject).webm", 1280.0));
        // Its source is not here, so it stands alone.
        assert!(fits("take (steady).mp4", 1280.0));
        assert!(!fits("run.mp4", 3840.0));
    }

    #[test]
    fn a_new_shot_ends_the_room_and_the_movement() {
        // Eight frames: a dark checkerboard, then a bright one from frame 4 on.
        let frames: Vec<Seen> = (0..8)
            .map(|i| {
                let (low, high) = if i < 4 { (20, 60) } else { (180, 250) };
                let pixel = |at: usize| {
                    if (at / 4).is_multiple_of(2) {
                        low
                    } else {
                        high
                    }
                };
                let bgra: Vec<u8> = (0..48 * 32).flat_map(|at| [pixel(at); 4]).collect();
                see(&bgra, (48, 32))
            })
            .collect();
        let flow = json!({ "flow": { "cols": 1, "rows": 1, "u": [4.8], "v": [0.0] } });
        let found = moments(&frames, &vec![flow; 8], (48, 32));
        assert_eq!(found[2].room, [0.5, 0.25]);
        assert_eq!(found[4].room, [0.0, 1.0]);
        assert_eq!((found[3].after, found[4].before), (None, None));
        // 4.8 of 48 pixels, four times a second.
        assert_eq!(found[2].before.map(|m| m.camera), Some([0.4, 0.0]));
    }
}
