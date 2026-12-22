//! `depth {layer}`: how far away everything in a clip or a picture is, for programs that light it,
//! put things inside it or turn it into a space (`depth(uv)`, `facing(uv)`, `lamp(...)`).
//!
//! The frames the layer plays go small through Apple's Core ML build of Depth Anything V2 Small
//! (Apache-2.0, about 50 MB, fetched once) in the bundled kino-cutout helper. The model scales every
//! frame on its own, so each one is lined up with the one before (`Steady`), starting again at a
//! cut. The result is kept by the media file (`crate::depth_file`), and the layer notes it as
//! `depthMap`, so the picture is drawn again.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Instant;

use kino_ml::transcribe::WhisperModelSpec;
use kino_render_gpu::ffmpeg_pipe::{FfmpegPipeDecoder, PipeDecodeOptions, RgbaFrameBuffer};
use kino_schema::{Document, LayerType};
use serde_json::{Value, json};

use crate::AgentService;
use crate::depth_file::{DepthClip, Note, Shot, Writer, stretches};
use crate::reach_ops::Reached;
use crate::track_op::{cutout_helper, library_file, probe_video};

/// The model's own picture size.
const WIDTH: u32 = 518;
const HEIGHT: u32 = 392;
const PIXELS: usize = (WIDTH * HEIGHT) as usize;
const MODEL: &str = "DepthAnythingV2SmallF16.mlpackage";
/// The model's three files: folder, name, address, bytes and SHA-256.
const MODEL_FILES: [(&str, WhisperModelSpec<'static>); 3] = [
    (
        "Data/com.apple.CoreML/weights",
        WhisperModelSpec {
            file: "weight.bin",
            url: "https://huggingface.co/apple/coreml-depth-anything-v2-small/resolve/cfef6f6f2a70783dedc0bfae40cecbc2052285d3/DepthAnythingV2SmallF16.mlpackage/Data/com.apple.CoreML/weights/weight.bin",
            bytes: 49_419_072,
            sha256: "fa60d9b6a155734f59029ebb882fd54e549bfaee3539c1a9cbd2cbbab64a0fed",
        },
    ),
    (
        "Data/com.apple.CoreML",
        WhisperModelSpec {
            file: "model.mlmodel",
            url: "https://huggingface.co/apple/coreml-depth-anything-v2-small/resolve/cfef6f6f2a70783dedc0bfae40cecbc2052285d3/DepthAnythingV2SmallF16.mlpackage/Data/com.apple.CoreML/model.mlmodel",
            bytes: 399_433,
            sha256: "44ac97a3efcfd52113183fb2862ff59cd0368e9ec2e30a90a54980dd11407042",
        },
    ),
    (
        "",
        WhisperModelSpec {
            file: "Manifest.json",
            url: "https://huggingface.co/apple/coreml-depth-anything-v2-small/resolve/cfef6f6f2a70783dedc0bfae40cecbc2052285d3/DepthAnythingV2SmallF16.mlpackage/Manifest.json",
            bytes: 617,
            sha256: "2883ae290c48fe916dc5ececac03a7d847fa277165a49ef5652fa1d2b9cb55f7",
        },
    ),
];
/// The longest stretch one call reads (30 ms a frame), so one edit never runs for minutes.
const MAX_SECONDS: f64 = 60.0;
/// Faster clips are read every second, third ... frame.
const MAX_FPS: f64 = 30.0;
/// Videos past this are refused: no 4K decoding.
const MAX_SIDE: u32 = 2048;

/// One at a time: each decodes a clip and fills the Neural Engine.
static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub fn help() -> &'static str {
    "depth {layer}: works out how far away everything in a video or image layer is, for the part it plays (on this computer: Apple's Core ML build of Depth Anything V2, 50 MB fetched once, then about 30 ms a frame; files up to 1080p, 60 s a call). Programs on that layer can then read depth(uv) 0 near to 1 far, facing(uv) (the way each surface looks) and lamp(uv, at, reach) (a light inside the shot, with shadows); depthCut uses it too. Run it before the program, and again after the layer plays another part or file."
}

/// Lines each frame of a shot up with the one before it: the model answers every frame in its own
/// scale, and small changes from frame to frame are mostly its noise.
#[derive(Default)]
struct Steady {
    last: Vec<f32>,
    look: Vec<f32>,
    shots: Vec<(usize, Vec<u32>)>,
}

/// Where a shot's values are counted, to find its near and far ends.
const BINS: usize = 1024;

impl Steady {
    /// `frame` (more is nearer) lined up in place; `picture` is the RGBA frame it came from.
    fn next(&mut self, index: usize, frame: &mut [f32], picture: &[u8]) {
        let look: Vec<f32> = picture
            .as_chunks::<4>()
            .0
            .iter()
            .step_by(37)
            .flat_map(|p| [p[0], p[1], p[2]])
            .map(|v| f32::from(v) / 255.0)
            .collect();
        let sample = |values: &[f32]| values.iter().copied().step_by(13).collect::<Vec<f32>>();
        let (now, before) = (sample(frame), sample(&self.last));
        let cut = self.last.is_empty() || {
            let moved = look
                .iter()
                .zip(&self.look)
                .map(|(a, b)| (a - b).abs())
                .sum::<f32>()
                / look.len().max(1) as f32;
            let alike = alike(&now, &before);
            alike < 0.5 || (moved > 0.12 && alike < 0.9)
        };
        if cut {
            self.shots.push((index, vec![0; BINS]));
        } else {
            let (scale, shift) = line_up(&now, &before);
            for (value, last) in frame.iter_mut().zip(&self.last) {
                let lined = *value * scale + shift;
                let off = lined - last;
                *value = last + off * (off.abs() / 0.04).clamp(0.3, 1.0);
            }
        }
        if let Some((_, counts)) = self.shots.last_mut() {
            for value in frame.iter() {
                let at = ((value + 1.0) / 4.0 * BINS as f32) as usize;
                counts[at.min(BINS - 1)] += 1;
            }
        }
        self.last.clear();
        self.last.extend_from_slice(frame);
        self.look = look;
    }

    /// Each shot's far and near ends: the values 1% of it lies under and over.
    fn ends(&self) -> Vec<Shot> {
        let end = |counts: &[u32], share: f64| {
            let total: u64 = counts.iter().map(|c| u64::from(*c)).sum();
            let mut seen = 0;
            for (at, count) in counts.iter().enumerate() {
                seen += u64::from(*count);
                if seen as f64 >= total as f64 * share {
                    return (at as f32 + 0.5) / BINS as f32 * 4.0 - 1.0;
                }
            }
            3.0
        };
        self.shots
            .iter()
            .map(|(start, counts)| Shot {
                start: *start,
                far: end(counts, 0.01),
                near: end(counts, 0.99),
            })
            .collect()
    }
}

fn mean_and_spread(values: impl Iterator<Item = f32> + Clone) -> (f32, f32) {
    let count = values.clone().count().max(1) as f32;
    let mean = values.clone().sum::<f32>() / count;
    let spread = values.map(|v| (v - mean) * (v - mean)).sum::<f32>() / count;
    (mean, spread.sqrt())
}

/// How alike two frames are, 1 the same shape (correlation).
fn alike(a: &[f32], b: &[f32]) -> f32 {
    let (ma, sa) = mean_and_spread(a.iter().copied());
    let (mb, sb) = mean_and_spread(b.iter().copied());
    if sa < 1e-3 && sb < 1e-3 {
        return 1.0;
    }
    let both: f32 = a.iter().zip(b).map(|(x, y)| (x - ma) * (y - mb)).sum();
    both / a.len().max(1) as f32 / (sa * sb).max(1e-6)
}

/// The scale and shift that lay `now` over `before`, from the 60% of places that stayed put. The
/// scale is a ratio of spreads: a least-squares fit would shrink a little on every frame.
fn line_up(now: &[f32], before: &[f32]) -> (f32, f32) {
    let mut limit = f32::INFINITY;
    let (mut scale, mut shift) = (1.0, 0.0);
    for _ in 0..5 {
        let kept = now
            .iter()
            .zip(before)
            .filter(|(n, b)| (*n * scale + shift - *b).abs() <= limit);
        let (mn, sn) = mean_and_spread(kept.clone().map(|(n, _)| *n));
        let (mb, sb) = mean_and_spread(kept.map(|(_, b)| *b));
        if sn < 1e-4 || sb < 1e-4 {
            return (1.0, mb - mn);
        }
        scale = (sb / sn).clamp(0.2, 5.0);
        shift = mb - mn * scale;
        let mut off: Vec<f32> = now
            .iter()
            .zip(before)
            .map(|(n, b)| (n * scale + shift - b).abs())
            .collect();
        let at = off.len() * 6 / 10;
        limit = off.select_nth_unstable_by(at, f32::total_cmp).1.max(1e-4);
    }
    (scale, shift)
}

/// How far away the shot is at fifteen places, in words: a lamp or a word needs a depth to stand at.
fn places(values: &[f32], width: usize) -> String {
    let height = values.len() / width.max(1);
    let row = |y: f64| {
        [0.1, 0.3, 0.5, 0.7, 0.9]
            .map(|x| {
                let (cx, cy) = ((x * width as f64) as usize, (y * height as f64) as usize);
                let mut near: Vec<f32> = (cy.saturating_sub(4)..(cy + 5).min(height))
                    .flat_map(|py| {
                        (cx.saturating_sub(4)..(cx + 5).min(width)).map(move |px| (px, py))
                    })
                    .map(|(px, py)| values[py * width + px])
                    .collect();
                near.sort_by(f32::total_cmp);
                format!("{:.2}", near.get(near.len() / 2).copied().unwrap_or(1.0))
            })
            .join(" ")
    };
    format!(
        "y 0.2: {}; y 0.5: {}; y 0.8: {}",
        row(0.2),
        row(0.5),
        row(0.8)
    )
}

struct Job {
    helper: PathBuf,
    model: PathBuf,
    data_dir: PathBuf,
    id: String,
    media: PathBuf,
    note: Note,
    frames: usize,
}

type Pictures = Box<dyn FnMut() -> Result<Option<Vec<u8>>, String> + Send>;

/// The pictures to read, one after another, at the model's size.
fn pictures(job: &Job) -> Result<Pictures, String> {
    if job.note.fps <= 0.0 {
        let bytes = std::fs::read(&job.media).map_err(|e| e.to_string())?;
        let (w, h, rgba) = picture_of(&bytes)?;
        let whole = image::RgbaImage::from_raw(w, h, rgba).ok_or("the picture is broken")?;
        let small =
            image::imageops::resize(&whole, WIDTH, HEIGHT, image::imageops::FilterType::Triangle);
        let mut one = Some(small.into_raw());
        return Ok(Box::new(move || Ok(one.take())));
    }
    let options = PipeDecodeOptions {
        width: Some(WIDTH),
        height: Some(HEIGHT),
        start_secs: Some(job.note.first as f64 / job.note.fps),
        fps: Some(job.note.fps),
        on_grid: true,
        ..PipeDecodeOptions::default()
    };
    let config = kino_render_gpu::FfmpegPipeConfig::default();
    let mut decoder =
        FfmpegPipeDecoder::open(&config, &job.media, &options).map_err(|e| e.to_string())?;
    let (step, frames, mut read) = (job.note.step, job.frames as u64, 0_u64);
    Ok(Box::new(move || {
        while read < frames * step {
            let Some(RgbaFrameBuffer { data, .. }) =
                decoder.read_next_frame().map_err(|e| e.to_string())?
            else {
                return Ok(None);
            };
            read += 1;
            if (read - 1).is_multiple_of(step) {
                return Ok(Some(data));
            }
        }
        Ok(None)
    }))
}

fn picture_of(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let picture = kino_render_gpu::raster_cache::decode_image_to_rgba(bytes)
        .map_err(|e| format!("the picture could not be read: {e}"))?;
    Ok((picture.width, picture.height, picture.rgba.to_vec()))
}

/// Runs the helper over the job's frames and keeps what it says. Answers frames and shots.
fn measure(job: Job) -> Result<(usize, usize), String> {
    let mut next = pictures(&job)?;
    let mut child = helper_command(&job.helper, &job.model)
        .spawn()
        .map_err(|e| format!("the kino-cutout helper did not start: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("the helper took no input")?;
    let mut stdout = child.stdout.take().ok_or("the helper gave no output")?;
    // Two pictures ahead at most, so a long clip never fills the memory.
    let (sent, wanted) = std::sync::mpsc::sync_channel::<Vec<u8>>(2);
    let feeder = std::thread::spawn(move || -> Result<(), String> {
        while let Some(rgba) = next()? {
            // A helper that stopped says why itself.
            if stdin.write_all(&bgra(&rgba)).is_err() || sent.send(rgba).is_err() {
                break;
            }
        }
        Ok(())
    });
    let made = (|| -> Result<(usize, usize), String> {
        let saving = |e: std::io::Error| format!("the depth could not be saved: {e}");
        let mut out = Writer::new(&job.data_dir, job.note.clone()).map_err(saving)?;
        let mut steady = Steady::default();
        let mut bytes = vec![0_u8; PIXELS * 2];
        let mut count = 0;
        while stdout.read_exact(&mut bytes).is_ok() {
            let picture = wanted.recv().map_err(|_| "the helper answered too often")?;
            let mut frame = floats(&bytes);
            steady.next(count, &mut frame, &picture);
            out.push(&frame).map_err(saving)?;
            count += 1;
        }
        if count == 0 {
            return Err(String::new());
        }
        let shots = steady.ends();
        let cuts = shots.len();
        out.finish(&job.data_dir, (&job.id, &job.media), shots)
            .map_err(saving)?;
        Ok((count, cuts))
    })();
    drop(stdout);
    drop(wanted);
    let ended = child.wait_with_output().map_err(|e| e.to_string())?;
    let fed = feeder
        .join()
        .unwrap_or(Err("reading the clip stopped".into()));
    if !ended.status.success() {
        let said = String::from_utf8_lossy(&ended.stderr);
        let said: String = said.trim().chars().take(300).collect();
        return Err(format!("the kino-cutout helper stopped: {said}"));
    }
    fed?;
    made.map_err(|why| {
        if why.is_empty() {
            "no frame could be read in the part the layer plays".into()
        } else {
            why
        }
    })
}

/// The model's folder, fetched on first use. Answers whether it was fetched now.
async fn model(svc: &AgentService) -> Result<(PathBuf, bool), String> {
    let folder = svc.config().data_dir.join("models/depth").join(MODEL);
    let missing: Vec<_> = MODEL_FILES
        .iter()
        .filter(|(at, spec)| !folder.join(at).join(spec.file).is_file())
        .collect();
    if missing.is_empty() {
        return Ok((folder, false));
    }
    if svc.config().no_outside || crate::transcripts::fetch_refused().is_some() {
        return Err(format!(
            "depth needs its model (Depth Anything V2 Small, 50 MB) once, and kino is offline. Put {MODEL} from huggingface.co/apple/coreml-depth-anything-v2-small in {}.",
            folder.parent().unwrap_or(&folder).display()
        ));
    }
    for (at, spec) in missing {
        crate::transcripts::fetch_model(&folder.join(at), *spec)
            .await
            .map_err(|e| format!("depth could not fetch its model: {e}. Try again."))?;
    }
    Ok((folder, true))
}

/// How near everything is in one frame of a clip (0 is out of reach), with the grid's width and
/// height: `track {surface}` finds the flat ground or wall in it.
pub(crate) async fn nearness_at(
    svc: &AgentService,
    media: PathBuf,
    second: f64,
) -> Result<(Vec<f32>, usize, usize), String> {
    let (helper, _) = cutout_helper(svc, "Finding a surface", "track")?;
    let (model, _) = model(svc).await?;
    let read = move || -> Result<Vec<f32>, String> {
        let options = PipeDecodeOptions {
            width: Some(WIDTH),
            height: Some(HEIGHT),
            start_secs: Some(second),
            ..PipeDecodeOptions::default()
        };
        let config = kino_render_gpu::FfmpegPipeConfig::default();
        let mut decoder =
            FfmpegPipeDecoder::open(&config, &media, &options).map_err(|e| e.to_string())?;
        let picture = (decoder.read_next_frame().map_err(|e| e.to_string())?)
            .ok_or("the clip has no frame at that second")?;
        drop(decoder);
        let mut child = helper_command(&helper, &model)
            .spawn()
            .map_err(|e| format!("the kino-cutout helper did not start: {e}"))?;
        let mut stdin = child.stdin.take().ok_or("the helper took no input")?;
        // A helper that stopped says why itself.
        let _ = stdin.write_all(&bgra(&picture.data));
        drop(stdin);
        let ended = child.wait_with_output().map_err(|e| e.to_string())?;
        if !ended.status.success() || ended.stdout.len() < PIXELS * 2 {
            let said = String::from_utf8_lossy(&ended.stderr);
            let said: String = said.trim().chars().take(300).collect();
            return Err(format!("the kino-cutout helper stopped: {said}"));
        }
        Ok(floats(&ended.stdout[..PIXELS * 2]))
    };
    let near = tokio::task::spawn_blocking(read)
        .await
        .map_err(|e| e.to_string())??;
    Ok((near, WIDTH as usize, HEIGHT as usize))
}

fn helper_command(helper: &std::path::Path, model: &std::path::Path) -> Command {
    let mut command = Command::new(helper);
    command
        .arg("--depth")
        .arg("--model")
        .arg(model)
        .args(["--width", &WIDTH.to_string()])
        .args(["--height", &HEIGHT.to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn bgra(rgba: &[u8]) -> Vec<u8> {
    let pixels = rgba.as_chunks::<4>().0.iter();
    pixels.flat_map(|p| [p[2], p[1], p[0], p[3]]).collect()
}

fn floats(bytes: &[u8]) -> Vec<f32> {
    let halves = bytes.as_chunks::<2>().0.iter();
    halves
        .map(|b| half::f16::from_le_bytes(*b).to_f32())
        .collect()
}

pub async fn apply(svc: &AgentService, doc: &Document, op: &Value) -> Result<Reached, String> {
    let _turn = ONE_AT_A_TIME.lock().await;
    let mut next = doc.clone();
    let text = |key: &str| op.get(key).and_then(Value::as_str).unwrap_or("");
    let scene = next
        .scenes
        .iter_mut()
        .find(|s| s.id == text("sceneId"))
        .ok_or("depth needs a scene.")?;
    let duration = scene.duration;
    let layer = scene
        .layers
        .iter_mut()
        .find(|l| l.id == text("layerId"))
        .ok_or("depth needs layer: a video or image layer's name or code.")?;
    let name = layer.name.clone();
    if !matches!(layer.layer_type, LayerType::Video | LayerType::Image) {
        return Err(format!(
            "depth reads a video or image layer, and \"{name}\" is a {} layer.",
            layer.layer_type.as_str()
        ));
    }
    let (id, media) = library_file(svc, layer)?;
    let still = layer.layer_type == LayerType::Image;
    if still && [".gif", ".svg"].iter().any(|kind| id.ends_with(kind)) {
        return Err(format!(
            "depth reads photos, drawings and clips, and \"{name}\" is a {} file. Import it as a PNG or an MP4.",
            id.rsplit('.').next().unwrap_or_default().to_uppercase()
        ));
    }
    let started = Instant::now();
    let probed = media.clone();
    let (size, fps) = tokio::task::spawn_blocking(move || {
        if still {
            let bytes = std::fs::read(&probed).map_err(|e| e.to_string())?;
            return picture_of(&bytes).map(|(w, h, _)| ((w, h), 0.0));
        }
        probe_video(&probed).map(|(w, h, fps)| ((w, h), fps))
    })
    .await
    .map_err(|e| e.to_string())??;
    if !still && size.0.max(size.1) > MAX_SIDE {
        return Err(format!(
            "\"{name}\" is {}x{}; depth reads files up to 1080p (no 4K decoding). Import a 1080p copy and use it.",
            size.0, size.1
        ));
    }
    let [from, to] = if still {
        [0.0, 0.0]
    } else {
        crate::line_art::played_range(layer, duration)
    };
    if to - from > MAX_SECONDS {
        return Err(format!(
            "\"{name}\" plays {:.0} s of its file; depth reads at most {MAX_SECONDS:.0} s. Split the layer and run it on the part the program is on.",
            to - from
        ));
    }
    let step = (fps / MAX_FPS - 0.01).ceil().max(1.0);
    let first = ((from + 0.001) * fps / step).floor() * step;
    let frames = (((to + 0.001) * fps - first) / step).floor().max(0.0) as usize + 1;
    let (first, step) = (first as u64, step as u64);
    let last = first + (frames as u64 - 1) * step;
    let data_dir = svc.config().data_dir.clone();
    let known = |id: &str, media: &std::path::Path| {
        stretches(&data_dir, id, media)
            .into_iter()
            // A frame or two less than asked is the end of the file.
            .filter(|(a, b, _)| *a <= first && *b + 3 * step >= last)
            .find_map(|(_, _, path)| DepthClip::open(&path))
    };
    let said = if known(&id, &media).is_some() {
        "kept from before".to_string()
    } else {
        let (helper, _) = cutout_helper(svc, "Depth", "depth")?;
        let (model, fetched) = model(svc).await?;
        let job = Job {
            helper,
            model,
            data_dir: data_dir.clone(),
            id: id.clone(),
            media: media.clone(),
            note: Note {
                width: WIDTH as usize,
                height: HEIGHT as usize,
                fps,
                first,
                step,
                picture: [size.0, size.1],
                shots: Vec::new(),
                offsets: Vec::new(),
            },
            frames,
        };
        let (made, shots) = tokio::task::spawn_blocking(move || measure(job))
            .await
            .map_err(|e| format!("depth stopped: {e}"))?
            .map_err(|e| format!("depth of \"{name}\": {e}."))?;
        format!(
            "{made} frame{}, {shots} shot{}, {:.1} s{}",
            if made == 1 { "" } else { "s" },
            if shots == 1 { "" } else { "s" },
            started.elapsed().as_secs_f64(),
            if fetched {
                " (the model was fetched)"
            } else {
                ""
            }
        )
    };
    let round = |v: f64| (v * 100.0).round() / 100.0;
    let middle = f64::midpoint(from, to);
    let places = known(&id, &media)
        .and_then(|clip| Some((clip.index_at(middle)?, clip)))
        .and_then(|(at, clip)| Some(places(&clip.read(at)?, clip.note.width)))
        .map(|rows| {
            let when = if still {
                String::new()
            } else {
                format!(" at file second {}", round(middle))
            };
            format!(" Depth{when} at x 0.1 0.3 0.5 0.7 0.9 (0 near, 1 far): {rows}.")
        })
        .unwrap_or_default();
    layer.extra.insert(
        "depthMap".into(),
        json!({ "from": round(from), "to": round(to) }),
    );
    let part = if still {
        String::new()
    } else {
        format!(" for file seconds {} to {}", round(from), round(to))
    };
    Ok(Reached {
        document: next,
        notes: vec![format!(
            "depth: \"{name}\" knows how far away things are{part} ({said}); a program on it can read depth(uv), light it with lamp(uv, at, reach) and move through it with space_at(uv, deep): library {{topic:\"guide\", name:\"inside-a-shot\"}}.{places}"
        )],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shot_keeps_one_scale_and_a_cut_starts_another() {
        let ramp = |scale: f32, shift: f32| -> Vec<f32> {
            (0..20_000)
                .map(|i| (i % 200) as f32 / 200.0 * scale + shift)
                .collect()
        };
        let (gray, white) = (vec![90_u8; 80_000], vec![250_u8; 80_000]);
        let mut steady = Steady::default();
        let mut first = ramp(0.8, 0.1);
        steady.next(0, &mut first, &gray);
        // The model answers the same picture in another scale.
        let mut second = ramp(0.5, 0.3);
        steady.next(1, &mut second, &gray);
        let off = first
            .iter()
            .zip(&second)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(off < 0.01, "{off}");
        let mut other: Vec<f32> = ramp(0.8, 0.1).into_iter().rev().collect();
        steady.next(2, &mut other, &white);
        let ends = steady.ends();
        assert_eq!(ends.iter().map(|s| s.start).collect::<Vec<_>>(), [0, 2]);
        assert!((ends[0].far - 0.1).abs() < 0.03 && (ends[0].near - 0.9).abs() < 0.03);
    }

    /// A stand-in for the helper: the top half of its answer is far, the lower half near.
    #[test]
    fn what_the_helper_says_is_kept_and_read_back_by_the_media_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("kino-depth-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("folder");
        let (helper, media) = (dir.join("helper.sh"), dir.join("photo.png"));
        let half = PIXELS;
        let says = format!(
            "#!/bin/sh\ncat > /dev/null\nhead -c {half} /dev/zero | tr '\\0' '4'\nhead -c {half} /dev/zero | tr '\\0' ';'\n"
        );
        std::fs::write(&helper, says).expect("helper");
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).expect("mode");
        image::RgbaImage::new(8, 6).save(&media).expect("photo");
        let job = Job {
            helper,
            model: dir.clone(),
            data_dir: dir.clone(),
            id: "photo.png".into(),
            media: media.clone(),
            note: Note {
                width: WIDTH as usize,
                height: HEIGHT as usize,
                fps: 0.0,
                first: 0,
                step: 1,
                picture: [8, 6],
                shots: Vec::new(),
                offsets: Vec::new(),
            },
            frames: 1,
        };
        assert_eq!(measure(job), Ok((1, 1)));
        let kept = stretches(&dir, "photo.png", &media);
        assert_eq!(kept.len(), 1);
        let clip = DepthClip::open(&kept[0].2).expect("a depth file");
        let values = clip
            .read(clip.index_at(3.0).expect("a picture is one frame"))
            .expect("read");
        assert!(
            values[0] > 0.98 && values[PIXELS - 1] < 0.02,
            "{} {}",
            values[0],
            values[PIXELS - 1]
        );
        assert_eq!(
            places(&values, WIDTH as usize),
            "y 0.2: 1.00 1.00 1.00 1.00 1.00; y 0.5: 0.00 0.00 0.00 0.00 0.00; y 0.8: 0.00 0.00 0.00 0.00 0.00"
        );
        std::fs::remove_dir_all(&dir).expect("cleaned");
    }
}
