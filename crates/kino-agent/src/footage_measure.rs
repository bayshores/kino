//! Clip visual analysis for moment ranking:
//! how bright each moment is, how much it changes and moves, where the faces and text are, and
//! what happens on screen (impacts, light, motion), measured on this computer and kept beside the
//! file as `.footage-v2`, so a clip is measured once. Its sound's loudness every half second is
//! kept as `.loudness-v1`.
//!
//! How a video is measured:
//!   1. FFmpeg decodes it at 4 frames a second, at most 480 pixels on the long side.
//!   2. kino works out each frame's brightness and how much it differs from the frame before.
//!   3. The kino-measure helper (Apple Vision) gets each frame with jobs: optical flow every frame
//!      (motion), faces and text twice a second, a few dozen frames a run.
//!   4. A tiny gray copy of every frame finds the biggest changes; around them (and 3 spread
//!      moments) FFmpeg decodes short windows at the clip's own rate, and `footage_events` finds
//!      impacts, light and motion at the frame.
//!
//! Without the helper, faces and text are null (unknown) and motion is null. One measure runs at a
//! time in this process.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use kino_blocks::footage_plan::burned_text::burned_text_facts;
use kino_platform::helpers::{HelperDiscovery, HelperKind, MeasureHelper, MeasureJobs};
use kino_store::MediaRecord;
use serde_json::{Value, json};

use crate::AgentService;
use crate::audio_measure::{decode_mono_at, keep, sidecar};
use crate::footage_events::{
    Event, Window, event_windows, footage_events, js_round, r3, reduce_gray,
};

pub(crate) const FOOTAGE_VERSION: u64 = 2;
pub(crate) const LOUDNESS_VERSION: u64 = 1;
const FPS: f64 = 4.0;
const SIDE: f64 = 480.0;
/// Faces and text are read on every second sample.
const TEXT_EVERY: usize = 2;
/// Frames sent to the helper in one run (about 12 MB at 480x270), the last one sent again first in
/// the next run so its flow has the frame before.
const HELPER_RUN: usize = 24;

pub(crate) static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The size a clip is measured at: at most `side` on the long side, even, at least 16.
pub(crate) fn measure_size(width: f64, height: f64, side: f64) -> (usize, usize) {
    let scale = (side / width.max(height)).min(1.0);
    let even = |value: f64| (2.0 * js_round(value * scale / 2.0)).max(16.0) as usize;
    (even(width), even(height))
}

/// The most pixels of a video frame kino decodes: about 1920x1080 worth, with room for wide
/// (2048x858) and tall (1920x1200) frames. 1440p and 4K stay out (a smaller copy is the input).
const MOST_DECODE_PIXELS: f64 = 1920.0 * 1200.0;

/// True when a frame of this size is too big to decode, whatever its shape.
pub(crate) fn over_1080p(width: f64, height: f64) -> bool {
    width * height > MOST_DECODE_PIXELS
}

/// Why a clip of this size is not measured, or None when it may be decoded.
pub(crate) fn too_big(file: &Path, (width, height): (f64, f64)) -> Option<String> {
    over_1080p(width, height).then(|| {
        let name = file.file_name().map_or_else(
            || file.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        format!(
            "{name} is {width}x{height}; clips are measured up to 1080p (no 4K decoding): import a 1080p copy and measure that"
        )
    })
}

fn read_kept(file: &Path, suffix: &str, version: u64) -> Option<Value> {
    let text = std::fs::read(sidecar(file, suffix)).ok()?;
    let saved: Value = serde_json::from_slice(&text).ok()?;
    (saved["version"].as_u64() == Some(version)).then_some(saved)
}

/// The measures kept beside a video file, or None when it was not measured yet.
pub(crate) fn kept_footage(file: &Path) -> Option<Value> {
    read_kept(
        file,
        &format!(".footage-v{FOOTAGE_VERSION}"),
        FOOTAGE_VERSION,
    )
}

/// The version of a record's `burnedText`.
const BURNED_TEXT_VERSION: u64 = 5;

/// The burned-in text of a measured clip (marks, subtitles and words by file second), or None when
/// this computer read no text in it.
fn burned_text(measured: &Value) -> Option<Value> {
    // A reading that failed partway is not the clip's text: the record would keep it as complete.
    if measured["vision"]["text"] != true || !measured["vision"]["error"].is_null() {
        return None;
    }
    let frames: Vec<Value> = (measured["samples"].as_array()?.iter())
        .filter(|sample| sample["text"].is_array())
        .map(|sample| json!({ "t": sample["t"], "lines": sample["text"] }))
        .collect();
    let mut facts = burned_text_facts(&json!(frames));
    facts["version"] = json!(BURNED_TEXT_VERSION);
    facts["step"] = json!(TEXT_EVERY as f64 / FPS);
    Some(facts)
}

/// The measures of a library clip (`size` is {width, height, duration} from its media record). The
/// text read in it goes on the record as `burnedText`, once, for the burned-in text rules.
pub(crate) async fn clip_footage(
    svc: &AgentService,
    record: &MediaRecord,
    file: &Path,
    size: (f64, f64, f64),
) -> Result<Value, String> {
    let measured = footage(file, size, svc.config().repo_root.clone()).await?;
    save_burned_text(svc, record, &measured).await;
    Ok(measured)
}

/// Puts the text read in a clip measured before on its record, when the record has none yet: from
/// the measure kept beside the file, never a new one.
pub(crate) async fn save_kept_burned_text(svc: &AgentService, record: &MediaRecord, file: &Path) {
    if !record.extra.contains_key("burnedText")
        && let Some(measured) = kept_footage(file)
    {
        save_burned_text(svc, record, &measured).await;
    }
}

async fn save_burned_text(svc: &AgentService, record: &MediaRecord, measured: &Value) {
    if record.extra.contains_key("burnedText") {
        return;
    }
    let Some(burned) = burned_text(measured) else {
        return;
    };
    // A write that fails is tried again the next time the clip's measures or heroes are asked for.
    let _ = svc
        .media()
        .update_record(&record.id, |current| {
            let mut next = current.clone();
            next.extra.entry("burnedText".into()).or_insert(burned);
            Some(next)
        })
        .await;
}

/// The measures of a video file (kept beside it).
async fn footage(
    file: &Path,
    size: (f64, f64, f64),
    repo_root: Option<PathBuf>,
) -> Result<Value, String> {
    if let Some(saved) = kept_footage(file) {
        return Ok(saved);
    }
    if let Some(refused) = too_big(file, (size.0, size.1)) {
        return Err(refused);
    }
    let _one = ONE_AT_A_TIME.lock().await;
    if let Some(saved) = kept_footage(file) {
        return Ok(saved);
    }
    let (helper, _) = measure_helper(repo_root).await.unzip();
    let owned = file.to_path_buf();
    let handle = tokio::runtime::Handle::current();
    let measured =
        tokio::task::spawn_blocking(move || measure_video(&owned, size, helper, 0, None, &handle))
            .await
            .map_err(|e| format!("the footage measure stopped: {e}"))??;
    keep(file, &format!(".footage-v{FOOTAGE_VERSION}"), &measured);
    Ok(measured)
}

/// The measure helper and what it can do, when it can read flow or text.
pub(crate) async fn measure_helper(
    repo_root: Option<PathBuf>,
) -> Option<(MeasureHelper, kino_platform::helpers::MeasureAbilities)> {
    let path = HelperDiscovery::for_current_process(repo_root).resolve(HelperKind::Measure)?;
    let helper = MeasureHelper::new(path);
    match helper.abilities(None).await {
        Ok(able) if able.flow || able.text => Some((helper, able)),
        _ => None,
    }
}

/// A footage finder scan copy's measure (the original's `measure(file, {events: false, subjects:
/// true})`): no events, and where faces are read, where the eye goes (`saliency`) and each whole
/// body's box (`people`) when this computer's Vision has them. Not kept: the copy is removed after
/// its scan. One measure at a time, as `footage`. `part` is the seconds measured: (start, length).
pub(crate) async fn scan_measure(
    file: &Path,
    size: (f64, f64, f64),
    part: (f64, f64),
    repo_root: Option<PathBuf>,
) -> Result<Value, String> {
    if let Some(refused) = too_big(file, (size.0, size.1)) {
        return Err(refused);
    }
    let _one = ONE_AT_A_TIME.lock().await;
    let (helper, subjects) = match measure_helper(repo_root).await {
        Some((helper, able)) => {
            let mut subjects = 0;
            if able.saliency {
                subjects |= MeasureJobs::SALIENCY;
            }
            if able.people {
                subjects |= MeasureJobs::PEOPLE;
            }
            (Some(helper), subjects)
        }
        None => (None, 0),
    };
    let owned = file.to_path_buf();
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        measure_video(&owned, size, helper, subjects, Some(part), &handle)
    })
    .await
    .map_err(|e| format!("the footage measure stopped: {e}"))?
}

/// The loudness of a video's sound (kept beside it): {version, loud, curve: dB every half second}.
pub(crate) async fn loudness(file: &Path) -> Result<Value, String> {
    let suffix = format!(".loudness-v{LOUDNESS_VERSION}");
    if let Some(saved) = read_kept(file, &suffix, LOUDNESS_VERSION) {
        return Ok(saved);
    }
    let owned = file.to_path_buf();
    let measured = tokio::task::spawn_blocking(move || measure_loudness(&owned))
        .await
        .map_err(|e| format!("the loudness measure stopped: {e}"))??;
    keep(file, &suffix, &measured);
    Ok(measured)
}

fn measure_loudness(file: &Path) -> Result<Value, String> {
    let samples = decode_mono_at(file, 16_000)?;
    let db = kino_ml::transcribe::energy_frames(&samples);
    let level = kino_ml::transcribe::silence_level(&db);
    let sounding: Vec<f64> = db
        .iter()
        .filter(|v| **v >= level)
        .map(|v| f64::from(*v))
        .collect();
    let loud = if sounding.is_empty() {
        -60.0
    } else {
        sounding.iter().sum::<f64>() / sounding.len() as f64
    };
    let curve: Vec<f64> = db
        .chunks(50)
        .map(|part| {
            let power: f64 = part.iter().map(|v| 10f64.powf(f64::from(*v) / 10.0)).sum();
            js_round(10.0 * (power / part.len().max(1) as f64 + 1e-10).log10() * 10.0) / 10.0
        })
        .collect();
    Ok(json!({ "version": LOUDNESS_VERSION, "loud": js_round(loud * 10.0) / 10.0, "curve": curve }))
}

pub(crate) fn ffmpeg() -> PathBuf {
    kino_render_gpu::FfmpegPipeConfig::default().ffmpeg_path
}

/// Reads exactly one frame; false at the end of the stream.
pub(crate) fn read_frame(from: &mut impl Read, frame: &mut [u8]) -> bool {
    let mut filled = 0;
    while filled < frame.len() {
        match from.read(&mut frame[filled..]) {
            Ok(0) | Err(_) => return false,
            Ok(n) => filled += n,
        }
    }
    true
}

/// The last line FFmpeg wrote on its error stream, read on a thread of its own.
pub(crate) fn error_tail(child: &mut std::process::Child) -> std::thread::JoinHandle<String> {
    let stderr = child.stderr.take();
    std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut stderr) = stderr {
            let _ = stderr.read_to_string(&mut text);
        }
        text.trim().lines().last().unwrap_or_default().to_string()
    })
}

/// How fast the picture moves in frame widths a second from the helper's flow grid: the mean cell
/// (motion) and the median cell (the camera: a pan moves most cells alike).
fn flow_speeds(flow: &Value, width: f64) -> Option<(f64, f64)> {
    let u = flow["u"].as_array()?;
    let v = flow["v"].as_array()?;
    if u.is_empty() {
        return None;
    }
    let mut speeds: Vec<f64> = u
        .iter()
        .zip(v)
        .map(|(a, b)| a.as_f64().unwrap_or(0.0).hypot(b.as_f64().unwrap_or(0.0)))
        .collect();
    let mean = speeds.iter().sum::<f64>() / speeds.len() as f64;
    speeds.sort_by(f64::total_cmp);
    let middle = speeds.len() >> 1;
    let median = if speeds.len() % 2 == 1 {
        speeds[middle]
    } else {
        (speeds[middle - 1] + speeds[middle]) / 2.0
    };
    Some((mean / width * FPS, median / width * FPS))
}

/// Frames handed to the helper a few dozen at a time; one answer a frame, in order.
pub(crate) struct HelperRuns<'a> {
    helper: &'a MeasureHelper,
    handle: &'a tokio::runtime::Handle,
    size: (usize, usize),
    pending: Vec<(u16, Vec<u8>)>,
    last: Option<Vec<u8>>,
    pub(crate) answers: Vec<Value>,
    pub(crate) error: Option<String>,
}

impl<'a> HelperRuns<'a> {
    pub(crate) fn new(
        helper: &'a MeasureHelper,
        handle: &'a tokio::runtime::Handle,
        size: (usize, usize),
    ) -> Self {
        Self {
            helper,
            handle,
            size,
            pending: Vec::new(),
            last: None,
            answers: Vec::new(),
            error: None,
        }
    }

    pub(crate) fn send(&mut self, jobs: u16, frame: Vec<u8>) {
        self.pending.push((jobs, frame));
        if self.pending.len() >= HELPER_RUN {
            self.flush();
        }
    }

    pub(crate) fn flush(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending);
        let lead = usize::from(self.last.is_some());
        if self.error.is_none() {
            let mut frames: Vec<(MeasureJobs, &[u8])> = Vec::with_capacity(pending.len() + 1);
            if let Some(last) = &self.last {
                frames.push((MeasureJobs::new(0), last));
            }
            frames.extend(
                pending
                    .iter()
                    .map(|(j, f)| (MeasureJobs::new(*j), f.as_slice())),
            );
            let (w, h) = (self.size.0 as u32, self.size.1 as u32);
            match self
                .handle
                .block_on(self.helper.measure_frames(w, h, &frames, None))
            {
                Ok(found) => {
                    for index in 0..pending.len() {
                        let answer = found.iter().find(|a| a.i == index + lead);
                        self.answers.push(
                            answer
                                .and_then(|a| serde_json::to_value(a).ok())
                                .unwrap_or_else(|| json!({})),
                        );
                    }
                }
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        if self.error.is_some() {
            self.answers
                .extend(std::iter::repeat_n(json!({}), pending.len()));
        }
        self.last = pending.into_iter().last().map(|(_, frame)| frame);
    }
}

/// `subjects`: the saliency and people job bits asked with the faces; `part` measures only that
/// stretch (start, length) of the file, without its events.
fn measure_video(
    file: &Path,
    (width, height, duration): (f64, f64, f64),
    helper: Option<MeasureHelper>,
    subjects: u16,
    part: Option<(f64, f64)>,
    handle: &tokio::runtime::Handle,
) -> Result<Value, String> {
    let (w, h) = measure_size(width, height, SIDE);
    let mut command = Command::new(ffmpeg());
    command.args(["-hide_banner", "-nostdin", "-v", "error", "-threads", "2"]);
    if let Some((start, length)) = part {
        command.args(["-ss", &r3(start).to_string(), "-t", &r3(length).to_string()]);
    }
    let from = part.map_or(0.0, |(start, _)| start);
    let mut child = command
        .arg("-i")
        .arg(file)
        .args(["-map", "0:V:0", "-an", "-sn", "-dn", "-vf"])
        .arg(format!("fps={FPS},scale={w}:{h}:flags=area,format=bgra"))
        .args(["-f", "rawvideo", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("FFmpeg did not start: {e}"))?;
    let tail = error_tail(&mut child);
    let mut stdout = child.stdout.take().ok_or("FFmpeg gave no picture")?;
    let mut runs = helper
        .as_ref()
        .map(|helper| HelperRuns::new(helper, handle, (w, h)));
    let mut samples: Vec<Value> = Vec::new();
    let mut previous: Option<Vec<f64>> = None;
    let mut frame = vec![0u8; w * h * 4];
    while read_frame(&mut stdout, &mut frame) {
        let index = samples.len();
        // Brightness and a small gray copy (every 8th pixel), for differences.
        let mut gray = Vec::new();
        for y in (0..h).step_by(8) {
            for x in (0..w).step_by(8) {
                let at = (y * w + x) * 4;
                let (b, g, r) = (frame[at], frame[at + 1], frame[at + 2]);
                gray.push(
                    (0.114 * f64::from(b) + 0.587 * f64::from(g) + 0.299 * f64::from(r)) / 255.0,
                );
            }
        }
        let luma = gray.iter().sum::<f64>() / gray.len().max(1) as f64;
        let change = previous.as_ref().map_or(0.0, |before| {
            gray.iter()
                .zip(before)
                .map(|(a, b)| (a - b).abs())
                .sum::<f64>()
                / gray.len().max(1) as f64
        });
        previous = Some(gray);
        samples.push(
            json!({ "t": r3(from + index as f64 / FPS), "luma": r3(luma), "change": r3(change) }),
        );
        if let Some(runs) = runs.as_mut() {
            let mut jobs = if index > 0 { MeasureJobs::FLOW } else { 0 };
            if index.is_multiple_of(TEXT_EVERY) {
                jobs |= MeasureJobs::TEXT | MeasureJobs::FACES | subjects;
            }
            runs.send(jobs, std::mem::replace(&mut frame, vec![0u8; w * h * 4]));
        }
    }
    drop(stdout);
    let status = child.wait().map_err(|e| e.to_string())?;
    let problem = tail.join().unwrap_or_default();
    if !status.success() && samples.is_empty() {
        return Err(format!(
            "FFmpeg could not decode the video: {}",
            if problem.is_empty() {
                format!("exit {status}")
            } else {
                problem
            }
        ));
    }
    let mut vision_error = None;
    let answers = match runs.as_mut() {
        Some(runs) => {
            runs.flush();
            vision_error = runs.error.clone();
            std::mem::take(&mut runs.answers)
        }
        None => Vec::new(),
    };
    let (mut faces, mut text, mut people) = (false, false, false);
    let bodies = subjects & MeasureJobs::PEOPLE != 0;
    for (index, sample) in samples.iter_mut().enumerate() {
        let answer = answers.get(index).cloned().unwrap_or_else(|| json!({}));
        match flow_speeds(&answer["flow"], w as f64) {
            Some((motion, camera)) => {
                sample["motion"] = json!(r3(motion));
                sample["camera"] = json!(r3(camera));
            }
            None => sample["motion"] = Value::Null,
        }
        if answer["faces"].is_array() {
            sample["faces"] = answer["faces"].clone();
            faces = true;
        }
        if subjects & MeasureJobs::SALIENCY != 0 && answer["saliency"].is_array() {
            sample["saliency"] = answer["saliency"].clone();
        }
        // Each person's whole-body box (a figure on the stairs, not only a face).
        if let Some(found) = answer["people"].as_array().filter(|_| bodies) {
            let boxes: Vec<Value> = found
                .iter()
                .filter(|person| person["box"].is_array())
                .map(|person| person["box"].clone())
                .collect();
            sample["people"] = json!(boxes);
            people = true;
        }
        if let Some(lines) = answer["text"].as_array() {
            let kept: Vec<Value> = lines
                .iter()
                .filter(|line| line["c"].as_f64().unwrap_or(0.0) >= 0.3)
                .map(|line| {
                    let said: String = line["s"]
                        .as_str()
                        .unwrap_or_default()
                        .chars()
                        .take(80)
                        .collect();
                    json!({ "box": line["box"], "s": said })
                })
                .collect();
            sample["text"] = json!(kept);
            text = true;
        }
    }
    let length = if duration > 0.0 {
        duration
    } else {
        samples.len() as f64 / FPS
    };
    let flow = samples.iter().any(|s| !s["motion"].is_null());
    let mut vision = json!({ "faces": faces, "text": text, "flow": flow });
    if bodies {
        vision["people"] = json!(people);
    }
    if let Some(error) = vision_error {
        vision["error"] = json!(error);
    }
    let mut measured = json!({
        "version": FOOTAGE_VERSION, "duration": r3(length), "width": width, "height": height,
        "fps": FPS, "vision": vision, "samples": samples,
    });
    if part.is_some() {
        return Ok(measured);
    }
    match clip_events(file, length, (w, h)) {
        Ok((events, drawing, rate)) => {
            measured["events"] = json!(events.iter().map(Event::json).collect::<Vec<_>>());
            measured["drawing"] = drawing;
            measured["rate"] = json!(r3(rate));
        }
        Err(error) => {
            measured["events"] = Value::Null;
            measured["drawing"] = Value::Null;
            let first: String = error
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(200)
                .collect();
            measured["eventsError"] = json!(first);
        }
    }
    Ok(measured)
}

/// Gray frames of `length` seconds (None: to the end) from `start`, every frame at `size`, each
/// handed to `keep` as it arrives.
fn decode_gray(
    file: &Path,
    start: f64,
    length: Option<f64>,
    size: (usize, usize),
    mut keep: impl FnMut(&[u8]),
) -> Result<usize, String> {
    let mut command = Command::new(ffmpeg());
    command
        .args([
            "-hide_banner",
            "-nostdin",
            "-v",
            "error",
            "-threads",
            "2",
            "-ss",
        ])
        .arg(r3(start).to_string())
        .arg("-i")
        .arg(file);
    if let Some(length) = length {
        command.arg("-t").arg(r3(length).to_string());
    }
    let mut child = command
        .args([
            "-map",
            "0:V:0",
            "-an",
            "-sn",
            "-dn",
            "-fps_mode",
            "passthrough",
            "-vf",
        ])
        .arg(format!(
            "scale={}:{}:flags=area,format=gray",
            size.0, size.1
        ))
        .args(["-f", "rawvideo", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("FFmpeg did not start: {e}"))?;
    let tail = error_tail(&mut child);
    let mut stdout = child.stdout.take().ok_or("FFmpeg gave no picture")?;
    let mut frame = vec![0u8; size.0 * size.1];
    let mut read = 0;
    while read_frame(&mut stdout, &mut frame) {
        keep(&frame);
        read += 1;
    }
    drop(stdout);
    let status = child.wait().map_err(|e| e.to_string())?;
    let problem = tail.join().unwrap_or_default();
    if !status.success() && read == 0 {
        return Err(format!("FFmpeg could not decode a window: {problem}"));
    }
    Ok(read)
}

/// The clip's events from short windows decoded at its own rate: (events, drawing, rate).
fn clip_events(
    file: &Path,
    duration: f64,
    size: (usize, usize),
) -> Result<(Vec<Event>, Value, f64), String> {
    let config = kino_render_gpu::FfmpegPipeConfig::default();
    let rate = kino_render_gpu::ffmpeg_pipe::probe_media(&config, file)
        .map_err(|e| e.to_string())?
        .fps
        .filter(|fps| *fps > 0.0)
        .ok_or("the clip's frame rate could not be read")?;
    // Every frame, tiny, finds the moments (a 1-frame flash falls between the 4 a second samples),
    // keeping only the last 5 tiny frames.
    let (mut luma, mut change, mut back) = (Vec::new(), Vec::new(), Vec::<Option<f64>>::new());
    let mut recent: std::collections::VecDeque<Vec<u8>> = std::collections::VecDeque::new();
    let differ = |a: &[u8], b: &[u8]| {
        a.iter()
            .zip(b)
            .map(|(x, y)| f64::from(x.abs_diff(*y)))
            .sum::<f64>()
            / a.len() as f64
            / 255.0
    };
    decode_gray(file, 0.0, None, (64, 36), |gray| {
        let index = luma.len();
        let sum: f64 = gray.iter().map(|v| f64::from(*v)).sum();
        luma.push(sum / gray.len() as f64 / 255.0);
        change.push(recent.back().map_or(0.0, |last| differ(gray, last)));
        back.push(None);
        // back[k]: the least difference between frame k - 1 and frames k + 1 to k + 4.
        let low = index.saturating_sub(4).max(1);
        for (k, slot) in back.iter_mut().enumerate().take(index).skip(low) {
            let offset = index - (k - 1);
            if offset <= recent.len() {
                let diff = differ(gray, &recent[recent.len() - offset]);
                *slot = Some(slot.map_or(diff, |b: f64| b.min(diff)));
            }
        }
        recent.push_back(gray.to_vec());
        if recent.len() > 5 {
            recent.pop_front();
        }
    })?;
    let mut windows = Vec::new();
    for (start, end) in event_windows(&luma, &change, &back, rate, duration) {
        let first = (start * rate - 1e-6).ceil();
        let mut frames = Vec::new();
        decode_gray(
            file,
            ((first - 0.5) / rate).max(0.0),
            Some(end - first / rate),
            size,
            |gray| frames.push(reduce_gray(gray, size.0, size.1)),
        )?;
        windows.push(Window {
            start: first / rate,
            fps: rate,
            frames,
        });
    }
    let (events, drawing) = footage_events(&windows);
    Ok((events, drawing, rate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clip_is_measured_at_most_480_px_even() {
        assert_eq!(measure_size(3840.0, 2160.0, SIDE), (480, 270));
        assert_eq!(measure_size(320.0, 240.0, SIDE), (320, 240));
        assert_eq!(measure_size(1080.0, 1920.0, SIDE), (270, 480));
    }

    #[test]
    fn a_4k_clip_is_refused_before_any_decode() {
        let clip = Path::new("/clips/big.mp4");
        assert_eq!(too_big(clip, (1920.0, 1080.0)), None);
        assert_eq!(too_big(clip, (1080.0, 1920.0)), None);
        // What the importer keeps as 1080p is measured by its pixels, not its width.
        assert_eq!(too_big(clip, (2048.0, 858.0)), None);
        assert!(too_big(clip, (2560.0, 1440.0)).is_some());
        assert_eq!(
            too_big(clip, (3840.0, 2160.0)).as_deref(),
            Some(
                "big.mp4 is 3840x2160; clips are measured up to 1080p (no 4K decoding): import a 1080p copy and measure that"
            )
        );
    }
}
