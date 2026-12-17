//! `cut_out {layer, output?, engine?, ...}` (`backend/agent/cutout-operation.mjs`): Apple Vision
//! finds the subject of a picture or a clip through the kino-cutout helper, the matte is cleaned
//! (holes, edge, a five-frame median), grown, feathered and faded at open edges, and the result
//! goes into the library as "<name> (subject).webm" (".png" for a picture), "(silhouette)" or
//! "(matte).mp4". A copy of the layer right above it (or above `above`, or above the text that
//! `behind` names) plays it. One cut-out runs at a time; the finished file is kept, keyed by the
//! source file's size and modified time and the settings, so the same cut-out answers at once.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::channel;
use std::time::Instant;

use kino_ops::{OperationContext, UploadedMediaRecord, apply_operations, duplicate_layers};
use kino_schema::{Document, Layer};
use serde_json::{Map, Value, json};
use tokio::sync::Mutex;

use crate::AgentService;
use crate::cutout_matte::{
    DEFAULT_OPEN_EDGES, HOLE_SHARE, REFINE_RADIUS, Steadier, clean_matte, crispen, finish_matte,
    is_empty, luma_from_bgra, matte_box, soft_counts,
};
use crate::reach_ops::Reached;
use crate::refs::{RefKind, RefResolver};
use crate::track_op::{cache_key, cutout_helper, file_stamp, library_file, probe_video, prune};

/// Bumped when the cut-out's look changes, so old kept files are not reused.
const CUTOUT_FORMAT: u32 = 1;
/// Vision is given the picture at most this long on its long side (`ANALYSIS_SIDE`).
const ANALYSIS_SIDE: f64 = 1920.0;
/// Every this many frames the subject's box is read for the receipt (`OUTLINE_DEFAULTS.step`).
const BOX_STEP: usize = 4;
/// Up to this many [t, x0, y0, x1, y1] rows go in the layer's subjectPath (`PATH_SAMPLES`).
const PATH_SAMPLES: usize = 24;
/// The most kept cut-out records; the oldest go first.
const MAX_CACHED_CUTOUTS: usize = 200;
/// A person cut-out softer than this share is called see-through (`PERSON_SOFT`).
const PERSON_SOFT: f64 = 0.35;
const MAX_FPS: f64 = 60.0;
/// A cut-out made for a move leaves these effects on the clip (`MOVE_DROPS`).
const MOVE_DROPS: &[&str] = &["glow", "tritone", "duotone"];

static ONE_AT_A_TIME: Mutex<()> = Mutex::const_new(());

const OUTPUTS: &[&str] = &["subject", "silhouette", "matte", "outline"];
const ENGINES: &[&str] = &["auto", "subject", "person", "color"];
const FIELDS: &[&str] = &[
    "type",
    "op",
    "layer",
    "layerId",
    "scene",
    "sceneId",
    "output",
    "engine",
    "grow",
    "feather",
    "color",
    "invert",
    "points",
    "exclude",
    "time",
    "above",
    "behind",
    "name",
    "refine",
    "fillHoles",
    "openEdges",
    "edge",
    "width",
    "step",
    "detail",
    "at",
    "dur",
    "until",
    "keepInside",
    "referenceId",
    "behindText",
    "forMove",
    "optional",
];

pub fn help() -> &'static str {
    "cut_out {layer, output?:\"subject\"|\"silhouette\"|\"matte\", engine?:\"auto\"|\"subject\"|\"person\", grow?, feather?, color?, invert?, openEdges?:\"extend\"|\"fade\"|\"keep\"|px, edge?:\"auto\"|\"crisp\"|\"soft\", refine?, fillHoles?, above?, behind?, name?}: Apple Vision finds the subject of a video or image layer on this computer (no download) and a copy of the layer named \"<layer>-<output>\" (or name) plays it right above the layer: subject keeps its own pixels around a clear background, silhouette fills it with color (default #ffffff), matte is white on black (invert: black on white) for create_mask. grow and feather are layer pixels. above puts the copy above that layer; behind names a text layer that goes behind the subject (the text moves right above the clip, the copy above the text). Videos up to 1080p; the finished file is kept, so the same cut-out answers at once."
}

fn refuse_missing(what: &str) -> String {
    format!(
        "cut_out {what} is not in this app yet: the native app cannot do it. Nothing was changed and nothing was made up in its place."
    )
}

fn number_in(obj: &Map<String, Value>, key: &str, low: f64, high: f64) -> Option<bool> {
    obj.get(key)
        .map(|v| v.as_f64().is_some_and(|n| n >= low && n <= high))
}

fn is_hex(value: &str) -> bool {
    let digits = value.strip_prefix('#').unwrap_or("");
    (digits.len() == 3 || digits.len() == 6) && digits.chars().all(|c| c.is_ascii_hexdigit())
}

/// Checks the fields (`translate-checks.mjs checkCutOut`), resolves above and behind, and names
/// the new layer so later ops of the same edit can use it.
pub fn prepare(obj: &mut Map<String, Value>, resolver: &mut RefResolver) -> Result<(), String> {
    let unknown: Vec<&String> = obj
        .keys()
        .filter(|k| !FIELDS.contains(&k.as_str()))
        .collect();
    if let Some(first) = unknown.first() {
        return Err(format!(
            "cut_out has no field \"{first}\". It takes layer, output, engine, grow, feather, color, invert, above, behind, name, refine, fillHoles, openEdges and edge."
        ));
    }
    if obj.get("engine").and_then(Value::as_str) == Some("color") {
        return Err(refuse_missing(
            "engine \"color\" (clearing an image's flat background)",
        ));
    }
    let output = obj
        .get("output")
        .and_then(Value::as_str)
        .unwrap_or("subject")
        .to_string();
    if !OUTPUTS.contains(&output.as_str()) {
        return Err(format!(
            "output must be \"subject\", \"silhouette\", \"matte\" or \"outline\", not {}.",
            obj["output"]
        ));
    }
    if output == "outline" {
        return Err(refuse_missing(
            "output \"outline\" (the subject's edge as a moving path)",
        ));
    }
    for field in ["points", "exclude", "time"] {
        if obj.contains_key(field) {
            return Err(refuse_missing("points (picking objects by where they are)"));
        }
    }
    for field in ["at", "dur", "until"] {
        if obj.contains_key(field) {
            return Err(refuse_missing(
                "with at, dur or until (a span of its own); cut it out whole, then add Show and Hide animations to the copy",
            ));
        }
    }
    for field in ["width", "step", "detail"] {
        if obj.contains_key(field) {
            return Err(format!(
                "{field} is for output \"outline\" (the subject's outline as a vector path)."
            ));
        }
    }
    if obj.contains_key("keepInside") {
        return Err(
            "keepInside is for engine \"color\" (clearing an image's flat background).".into(),
        );
    }
    if let Some(engine) = obj.get("engine")
        && !engine.as_str().is_some_and(|e| ENGINES.contains(&e))
    {
        return Err(format!(
            "engine must be \"auto\", \"subject\", \"person\" or \"color\", not {engine}."
        ));
    }
    if let Some(edge) = obj.get("edge")
        && !edge
            .as_str()
            .is_some_and(|e| ["auto", "crisp", "soft"].contains(&e))
    {
        return Err(format!(
            "edge must be \"auto\" (default for a subject), \"crisp\" or \"soft\", not {edge}."
        ));
    }
    if let Some(refine) = obj.get("refine")
        && !(refine.is_boolean() || refine.as_f64().is_some_and(|r| (0.0..=40.0).contains(&r)))
    {
        return Err(format!(
            "refine must be true (default: the edge smoothed along the picture's own edges), false (Vision's edge as found) or a radius from 0 to 40 pixels, not {refine}."
        ));
    }
    if obj.get("fillHoles").is_some_and(|v| !v.is_boolean()) {
        return Err(
            "fillHoles must be true (default: small holes inside the subject are filled) or false."
                .into(),
        );
    }
    if let Some(open) = obj.get("openEdges")
        && !(open
            .as_str()
            .is_some_and(|o| ["fade", "keep", "extend"].contains(&o))
            || open.as_f64().is_some_and(|n| (0.0..=400.0).contains(&n)))
    {
        return Err(format!(
            "openEdges must be \"extend\" (a subject's default), \"fade\" (a silhouette's or matte's default), \"keep\" or a fade width from 0 to 400 pixels, not {open}."
        ));
    }
    if number_in(obj, "grow", -100.0, 100.0) == Some(false) {
        return Err(
            "grow must be a number of pixels from -100 to 100 (positive makes the subject bigger)."
                .into(),
        );
    }
    if number_in(obj, "feather", 0.0, 200.0) == Some(false) {
        return Err(
            "feather must be a number of pixels from 0 to 200 (how wide the soft edge is).".into(),
        );
    }
    if let Some(color) = obj.get("color") {
        if output != "silhouette" {
            return Err("color is the color of output \"silhouette\"; the subject keeps its own colors and a matte is white on black.".into());
        }
        if !color.as_str().is_some_and(is_hex) {
            return Err(format!(
                "color must be an opaque hex color such as \"#ffffff\", not {color} (fade the layer with opacity)."
            ));
        }
    }
    if let Some(invert) = obj.get("invert") {
        if output != "matte" {
            return Err("invert is for output \"matte\" (black subject on white, so a mask shows everything but the subject).".into());
        }
        if !invert.is_boolean() {
            return Err(format!("invert must be true or false, not {invert}."));
        }
    }
    let Some(layer_id) = obj
        .get("layerId")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        return Err(
            "cut_out needs layer: the video or image layer whose subject to cut out.".into(),
        );
    };
    // above: the layer the copy goes above; behind: the text that goes behind the subject.
    for (field, behind) in [("above", false), ("behind", true)] {
        let Some(raw) = obj.remove(field) else {
            continue;
        };
        if obj.contains_key("referenceId") {
            return Err("cut_out takes above or behind, not both.".into());
        }
        let raw = raw
            .as_str()
            .ok_or_else(|| format!("{field} names a layer of this scene."))?
            .to_string();
        let id = resolver
            .resolve(&raw, RefKind::Layer)
            .map_err(|e| e.message)?;
        obj.insert("referenceId".into(), json!(id));
        if behind {
            if output != "subject" {
                return Err("behind puts a layer behind the subject, so it takes output \"subject\" (the default).".into());
            }
            obj.insert("behindText".into(), json!(true));
        }
    }
    let layer_name = resolver
        .layer_name(&layer_id)
        .unwrap_or(&layer_id)
        .to_string();
    let base = strip_extension(&layer_name);
    let name = match obj.remove("name") {
        None => format!("{base}-{output}"),
        Some(Value::String(n)) if !n.trim().is_empty() && n.chars().count() <= 200 => n,
        Some(_) => {
            return Err("name must be a name of 1 to 200 characters for the new layer.".into());
        }
    };
    let name: String = name.chars().take(200).collect();
    let id = uuid::Uuid::new_v4().to_string();
    if let Some(scene) = obj.get("sceneId").and_then(Value::as_str) {
        resolver.declare_layer(id.clone(), scene.to_string(), name.clone());
    }
    obj.insert("cutoutName".into(), json!(name));
    obj.insert("cutoutId".into(), json!(id));
    Ok(())
}

/// A layer or file name without a picture or video extension.
fn strip_extension(name: &str) -> &str {
    let lower = name.to_ascii_lowercase();
    for ext in [
        ".mp4", ".webm", ".mov", ".png", ".jpg", ".jpeg", ".webp", ".gif",
    ] {
        if lower.ends_with(ext) && name.len() > ext.len() {
            return &name[..name.len() - ext.len()];
        }
    }
    name
}

/// A library file name without its extension (`mediaBaseName`).
fn base_name(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((base, ext)) if !base.is_empty() && ext.len() <= 5 => base,
        _ => name,
    }
}

fn label(layer: &Layer) -> &str {
    if layer.name.is_empty() {
        &layer.id
    } else {
        &layer.name
    }
}

/// The size Vision is given: the picture's own, at most ANALYSIS_SIDE long, even.
fn analysis_size(width: u32, height: u32) -> (usize, usize) {
    let scale = (ANALYSIS_SIDE / f64::from(width.max(height))).min(1.0);
    let even = |v: u32| (2.0 * (f64::from(v) * scale / 2.0).round()).max(2.0) as usize;
    (even(width), even(height))
}

#[derive(Clone, Copy, PartialEq)]
enum Output {
    Subject,
    Silhouette,
    Matte,
}

impl Output {
    fn name(self) -> &'static str {
        match self {
            Self::Subject => "subject",
            Self::Silhouette => "silhouette",
            Self::Matte => "matte",
        }
    }
}

/// One cut-out run: where, how big and what to make.
struct Job {
    helper: PathBuf,
    source: PathBuf,
    target: PathBuf,
    video: bool,
    size: (usize, usize),
    fps: f64,
    engine: &'static str,
    output: Output,
    grow: f64,
    feather: f64,
    open_edges: f64,
    crisp: bool,
    refine: f64,
    holes: f64,
    color: [u8; 3],
    invert: bool,
}

/// What a run found: frames, empty frames, the see-through share and the boxes it sampled.
struct Made {
    frames: usize,
    empty: usize,
    soft: f64,
    boxes: Vec<(usize, Option<[f64; 4]>)>,
}

fn drain(child: &mut Child) -> std::thread::JoinHandle<String> {
    let stderr = child.stderr.take();
    std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut err) = stderr {
            let _ = err.read_to_string(&mut text);
        }
        text
    })
}

fn tail(text: &str) -> String {
    let chars: Vec<char> = text.trim().chars().collect();
    chars[chars.len().saturating_sub(300)..].iter().collect()
}

/// Fills `buf` from `from`; false at a clean end of stream.
fn read_frame(from: &mut impl Read, buf: &mut [u8]) -> Result<bool, String> {
    let mut filled = 0;
    while filled < buf.len() {
        match from.read(&mut buf[filled..]) {
            Ok(0) if filled == 0 => return Ok(false),
            Ok(0) => return Err("a frame was cut short".into()),
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(true)
}

fn hex_color(value: &str) -> [u8; 3] {
    let digits = value.trim_start_matches('#');
    let full: String = if digits.len() == 3 {
        digits.chars().flat_map(|c| [c, c]).collect()
    } else {
        digits.to_string()
    };
    let byte = |i: usize| u8::from_str_radix(full.get(i..i + 2).unwrap_or("ff"), 16).unwrap_or(255);
    [byte(0), byte(2), byte(4)]
}

fn ffmpeg() -> Command {
    let mut cmd = Command::new(kino_render_gpu::FfmpegPipeConfig::default().ffmpeg_path);
    cmd.args(["-hide_banner", "-nostdin", "-v", "error"]);
    cmd
}

/// FFmpeg decodes the picture or clip to BGRA at the analysis size, the helper finds the matte of
/// each frame, the matte is cleaned, steadied and finished here, and a second FFmpeg encodes the
/// result. Each frame goes straight through; nothing is decoded twice.
fn run_cutout(job: &Job) -> Result<Made, String> {
    let (w, h) = job.size;
    let mut decode_cmd = ffmpeg();
    decode_cmd.arg("-i").arg(&job.source);
    let scale = format!("scale={w}:{h}:flags=area,format=bgra");
    if job.video {
        decode_cmd
            .args(["-map", "0:V:0", "-an", "-sn", "-dn", "-vf"])
            .arg(format!("fps=fps={}:round=near,{scale}", job.fps));
    } else {
        decode_cmd.args(["-frames:v", "1", "-vf"]).arg(scale);
    }
    decode_cmd.args(["-f", "rawvideo", "-pix_fmt", "bgra", "pipe:1"]);
    let mut decode = decode_cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("FFmpeg did not start: {e}"))?;
    let decode_err = drain(&mut decode);
    let mut helper = Command::new(&job.helper)
        .args(["--width", &w.to_string(), "--height", &h.to_string()])
        .args(["--engine", job.engine])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("The kino-cutout helper did not start: {e}"))?;
    let helper_err = drain(&mut helper);
    let (pix_in, pix_out) = match job.output {
        Output::Matte => ("gray", "gray"),
        _ => ("rgba", "rgba"),
    };
    let mut encode_cmd = ffmpeg();
    encode_cmd
        .args(["-y", "-f", "rawvideo", "-pix_fmt", pix_in, "-s"])
        .arg(format!("{w}x{h}"));
    if job.video {
        encode_cmd.arg("-r").arg(format!("{}", job.fps));
    }
    encode_cmd.args(["-i", "pipe:0", "-an", "-sn"]);
    let keys = (job.fps.round().max(1.0) as u32).to_string();
    if !job.video {
        encode_cmd.args([
            "-frames:v",
            "1",
            "-c:v",
            "png",
            "-pix_fmt",
            pix_out,
            "-f",
            "image2",
        ]);
    } else if job.output == Output::Matte {
        encode_cmd.args([
            "-c:v", "libx264", "-preset", "veryfast", "-crf", "14", "-g", &keys,
        ]);
        encode_cmd.args([
            "-keyint_min",
            &keys,
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
            "-f",
            "mp4",
        ]);
    } else {
        encode_cmd.args([
            "-c:v",
            "libvpx-vp9",
            "-pix_fmt",
            "yuva420p",
            "-crf",
            "18",
            "-b:v",
            "0",
        ]);
        encode_cmd.args([
            "-deadline",
            "realtime",
            "-cpu-used",
            "8",
            "-row-mt",
            "1",
            "-auto-alt-ref",
            "0",
        ]);
        encode_cmd.args(["-g", &keys, "-keyint_min", &keys, "-f", "webm"]);
    }
    let mut encode = encode_cmd
        .arg(&job.target)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("FFmpeg did not start: {e}"))?;
    let encode_err = drain(&mut encode);

    // The decoded pictures go to the helper and, through a queue, to the steadier here. The
    // helper holds up to 1 MB of mattes before it writes them (18 at 320x180), so a short queue
    // would wait on it forever; the queue stays small anyway, as the helper stops reading once its
    // own output is full.
    let (send, pictures) = channel::<Vec<u8>>();
    let mut decoded = decode.stdout.take().ok_or("FFmpeg gave no output.")?;
    let mut to_helper = helper
        .stdin
        .take()
        .ok_or("The kino-cutout helper took no input.")?;
    let writer = std::thread::spawn(move || {
        let mut buf = vec![0u8; w * h * 4];
        while let Ok(true) = read_frame(&mut decoded, &mut buf) {
            if send.send(buf.clone()).is_err() || to_helper.write_all(&buf).is_err() {
                break;
            }
        }
    });
    let mut from_helper = helper
        .stdout
        .take()
        .ok_or("The kino-cutout helper gave no output.")?;
    let mut to_encoder = encode.stdin.take().ok_or("FFmpeg took no input.")?;
    let mut steadier: Steadier<Vec<u8>> = Steadier::new(w, h);
    let mut made = Made {
        frames: 0,
        empty: 0,
        soft: 0.0,
        boxes: Vec::new(),
    };
    let (mut seen, mut soft) = (0usize, 0usize);
    let mut frame_out = Vec::with_capacity(w * h * 4);
    let mut emit = |matte: Vec<u8>, picture: Vec<u8>, made: &mut Made| -> Result<(), String> {
        let index = made.frames;
        made.frames += 1;
        if is_empty(&matte) {
            made.empty += 1;
        }
        if index.is_multiple_of(8) {
            let (s, f) = soft_counts(&matte);
            seen += s;
            soft += f;
        }
        if index.is_multiple_of(BOX_STEP) {
            made.boxes.push((index, matte_box(&matte, w, h)));
        }
        let mut matte = matte;
        if job.crisp {
            crispen(&mut matte);
        }
        let finished = finish_matte(&matte, w, h, job.grow, job.feather, job.open_edges);
        frame_out.clear();
        match job.output {
            Output::Matte => frame_out.extend(
                finished
                    .iter()
                    .map(|v| if job.invert { 255 - v } else { *v }),
            ),
            Output::Subject => {
                for (p, m) in picture.as_chunks::<4>().0.iter().zip(&finished) {
                    let alpha = (u32::from(p[3]) * u32::from(*m) + 127) / 255;
                    frame_out.extend([p[2], p[1], p[0], alpha as u8]);
                }
            }
            Output::Silhouette => {
                for m in &finished {
                    frame_out.extend([job.color[0], job.color[1], job.color[2], *m]);
                }
            }
        }
        to_encoder
            .write_all(&frame_out)
            .map_err(|e| format!("FFmpeg stopped taking frames: {e}"))
    };
    let mut matte = vec![0u8; w * h];
    let mut failure: Option<String> = None;
    loop {
        match read_frame(&mut from_helper, &mut matte) {
            Ok(true) => {}
            Ok(false) => break,
            Err(e) => {
                failure = Some(format!("kino-cutout: {e}"));
                break;
            }
        }
        let Ok(picture) = pictures.recv() else {
            failure = Some("kino-cutout gave more mattes than frames.".into());
            break;
        };
        let guide = luma_from_bgra(&picture);
        let cleaned = clean_matte(&matte, &guide, w, h, job.refine, job.holes);
        for (m, p) in steadier.push(cleaned, picture) {
            if let Err(e) = emit(m, p, &mut made) {
                failure.get_or_insert(e);
            }
        }
    }
    if failure.is_none() {
        for (m, p) in steadier.finish() {
            if let Err(e) = emit(m, p, &mut made) {
                failure.get_or_insert(e);
            }
        }
    }
    drop(emit);
    drop(to_encoder);
    drop(pictures);
    if failure.is_some() {
        // Nothing reads the helper any more: stop it and the reader so neither waits forever.
        let _ = helper.kill();
        let _ = decode.kill();
    }
    let _ = writer.join();
    let helper_status = helper.wait().map_err(|e| e.to_string())?;
    let decode_status = decode.wait().map_err(|e| e.to_string())?;
    let encode_status = encode.wait().map_err(|e| e.to_string())?;
    let (helper_text, decode_text, encode_text) = (
        helper_err.join().unwrap_or_default(),
        decode_err.join().unwrap_or_default(),
        encode_err.join().unwrap_or_default(),
    );
    if let Some(e) = failure {
        let said = tail(&format!("{helper_text} {decode_text} {encode_text}"));
        return Err(if said.is_empty() {
            e
        } else {
            format!("{e} ({said})")
        });
    }
    if !helper_status.success() {
        if helper_status.code() == Some(3) {
            return Err(format!(
                "The {} engine needs a newer macOS than this one: {}",
                job.engine,
                tail(&helper_text)
            ));
        }
        return Err(format!("kino-cutout failed: {}", tail(&helper_text)));
    }
    if !decode_status.success() {
        return Err(format!(
            "FFmpeg could not read the file: {}",
            tail(&decode_text)
        ));
    }
    if !encode_status.success() {
        return Err(format!(
            "FFmpeg could not write the cut-out: {}",
            tail(&encode_text)
        ));
    }
    made.soft = if seen > 0 {
        (1000.0 * soft as f64 / seen as f64).round() / 1000.0
    } else {
        0.0
    };
    Ok(made)
}

fn uploaded(record: &kino_store::MediaRecord) -> Option<UploadedMediaRecord> {
    serde_json::to_value(record)
        .ok()
        .and_then(|v| serde_json::from_value(v).ok())
}

fn round(value: f64, places: i32) -> f64 {
    let k = 10f64.powi(places);
    (value * k).round() / k
}

/// The engine to run and the helper, or the plain reason none can run here.
fn choose_engine(
    svc: &AgentService,
    asked: &str,
) -> Result<
    (
        PathBuf,
        kino_platform::helpers::CutoutEnginesInfo,
        &'static str,
    ),
    String,
> {
    let what = "cut_out";
    match asked {
        "person" => cutout_helper(svc, what, "person").map(|(p, i)| (p, i, "person")),
        "subject" => cutout_helper(svc, what, "subject").map(|(p, i)| (p, i, "subject")),
        _ => match cutout_helper(svc, what, "subject") {
            Ok((p, i)) => Ok((p, i, "subject")),
            Err(first) => cutout_helper(svc, what, "person")
                .map(|(p, i)| (p, i, "person"))
                .map_err(|_| first),
        },
    }
}

/// `cut_out` (`cutOut`): makes or reuses the cut-out file, then adds the copy layer.
pub async fn apply(svc: &AgentService, doc: &Document, op: &Value) -> Result<Reached, String> {
    let scene_id = op.get("sceneId").and_then(Value::as_str).unwrap_or("");
    let layer_id = op
        .get("layerId")
        .and_then(Value::as_str)
        .ok_or("cut_out needs layer: the video or image layer whose subject to cut out.")?;
    let scene = doc
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| format!("No scene \"{scene_id}\"."))?;
    let layer = scene
        .layers
        .iter()
        .find(|l| l.id == layer_id)
        .ok_or_else(|| format!("No layer \"{layer_id}\" in this scene."))?;
    let name = label(layer).to_string();
    let kind = layer.layer_type.as_str();
    if kind != "video" && kind != "image" {
        return Err(format!(
            "cut_out finds the subject of a video or image layer, and \"{name}\" is a {kind} layer."
        ));
    }
    let (media_id, file) = match library_file(svc, layer) {
        Ok(found) => found,
        Err(e) => return fall_back(doc, op, &name, e),
    };
    let record = svc.media().read_record(&media_id).ok().flatten();
    let mime = record
        .as_ref()
        .and_then(|r| r.mime.clone())
        .unwrap_or_default();
    if mime == "image/svg+xml" {
        return Err(format!(
            "\"{name}\" is an SVG drawing: its shapes already have their own transparency, so there is no photo to cut out."
        ));
    }
    let frame_count = record
        .as_ref()
        .and_then(|r| r.extra.get("frameCount"))
        .and_then(Value::as_f64)
        .unwrap_or(1.0);
    let animated = record
        .as_ref()
        .and_then(|r| r.extra.get("animated"))
        .and_then(Value::as_bool)
        == Some(true);
    if mime == "image/gif" && (animated || frame_count > 1.0) {
        return Err(format!(
            "\"{name}\" is an animated GIF; cut_out works on videos and still images. Import the clip as MP4 or WebM."
        ));
    }
    let video = kind == "video";
    let output = match op
        .get("output")
        .and_then(Value::as_str)
        .unwrap_or("subject")
    {
        "silhouette" => Output::Silhouette,
        "matte" => Output::Matte,
        _ => Output::Subject,
    };
    let cutout_id = op
        .get("cutoutId")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let cutout_name = op
        .get("cutoutName")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("{}-{}", strip_extension(&name), output.name()));
    let reference = op.get("referenceId").and_then(Value::as_str);
    let behind = op.get("behindText") == Some(&json!(true));
    if let Some(reference) = reference
        && !scene.layers.iter().any(|l| l.id == reference)
    {
        return Err(format!("No layer \"{reference}\" in this scene."));
    }

    let probe_file = file.clone();
    let (file_w, file_h, fps) = tokio::task::spawn_blocking(move || probe_video(&probe_file))
        .await
        .map_err(|e| e.to_string())??;
    if video && (file_w.max(file_h) > 1920 || file_w.min(file_h) > 1080) {
        return Err(format!(
            "The clip is {file_w}x{file_h}; cut_out reads videos up to 1080p (no 4K decoding). Import a 1080p copy and cut that out."
        ));
    }
    let asked = op
        .get("engine")
        .and_then(Value::as_str)
        .unwrap_or("auto")
        .to_string();
    let svc_for_helper = svc.clone();
    let chosen = tokio::task::spawn_blocking(move || choose_engine(&svc_for_helper, &asked))
        .await
        .map_err(|e| e.to_string())?;
    let (helper_path, info, engine) = match chosen {
        Ok(chosen) => chosen,
        Err(e) => return fall_back(doc, op, &name, e),
    };

    // grow, feather and a numeric openEdges are in the layer's own pixels; Vision's matte is at
    // the analysis size.
    let size = analysis_size(file_w, file_h);
    let per_layer = ((f64::from(file_w) / layer.width.max(1.0))
        * (f64::from(file_h) / layer.height.max(1.0)))
    .sqrt()
        * (size.0 as f64 / f64::from(file_w));
    let px = |key: &str| {
        round(
            op.get(key).and_then(Value::as_f64).unwrap_or(0.0) * per_layer,
            2,
        )
    };
    let open_default = (DEFAULT_OPEN_EDGES * size.0.min(size.1) as f64).round();
    let open_edges = match op.get("openEdges") {
        Some(Value::Number(_)) => px("openEdges"),
        Some(Value::String(s)) if s == "keep" => 0.0,
        Some(Value::String(s)) if s == "fade" => open_default,
        Some(Value::String(s)) if s == "extend" => -open_default,
        _ if output == Output::Subject => -open_default,
        _ => open_default,
    };
    let refine = match op.get("refine") {
        Some(Value::Bool(false)) => 0.0,
        Some(Value::Number(_)) => px("refine"),
        _ => REFINE_RADIUS,
    };
    let holes = if op.get("fillHoles") == Some(&json!(false)) {
        0.0
    } else {
        HOLE_SHARE
    };
    let crisp = op.get("edge").and_then(Value::as_str) == Some("crisp");
    let color = op
        .get("color")
        .and_then(Value::as_str)
        .unwrap_or("#ffffff")
        .to_string();
    let invert = op.get("invert") == Some(&json!(true));
    let file_name = record
        .as_ref()
        .and_then(|r| r.name.clone())
        .unwrap_or_else(|| name.clone());
    let extension = match (video, output) {
        (false, _) => "png",
        (true, Output::Matte) => "mp4",
        (true, _) => "webm",
    };
    let made_name = format!("{} ({}).{extension}", base_name(&file_name), output.name());

    let _turn = ONE_AT_A_TIME.lock().await;
    let (bytes, modified) = file_stamp(&file);
    let key = cache_key(&json!({
        "format": CUTOUT_FORMAT, "file": [media_id, bytes, modified.to_string()],
        "helper": info.version, "macOS": info.mac_os.split('.').next(), "engine": engine,
        "output": output.name(), "grow": px("grow"), "feather": px("feather"), "open": open_edges,
        "refine": refine, "holes": holes, "crisp": crisp, "color": color, "invert": invert,
        "name": made_name,
    }));
    let cache_dir = svc.config().data_dir.join("cache").join("cutout");
    let saved_path = cache_dir.join(format!("{key}.json"));
    let saved: Option<Value> = std::fs::read_to_string(&saved_path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok());
    let known = saved.as_ref().and_then(|s| {
        let id = s["mediaId"].as_str()?;
        svc.media().read_record(id).ok().flatten()
    });
    let (facts, copy_record, cached) = match (saved, known) {
        (Some(s), Some(r)) => (s, r, true),
        _ => {
            let work = svc
                .config()
                .data_dir
                .join("cache")
                .join(format!(".cutout-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
            let job = Job {
                helper: helper_path,
                source: file.clone(),
                target: work.join(&made_name),
                video,
                size,
                fps: if fps > 0.0 { fps.min(MAX_FPS) } else { 30.0 },
                engine,
                output,
                grow: px("grow"),
                feather: px("feather"),
                open_edges,
                crisp,
                refine,
                holes,
                color: hex_color(&color),
                invert,
            };
            let started = Instant::now();
            let (made, job) = match on_blocking(job).await {
                Ok(done) => done,
                Err(e) => {
                    let _ = std::fs::remove_dir_all(&work);
                    return Err(e);
                }
            };
            if made.frames == 0 {
                let _ = std::fs::remove_dir_all(&work);
                return Err(format!("\"{name}\" has no picture to cut out."));
            }
            if made.empty == made.frames {
                let _ = std::fs::remove_dir_all(&work);
                return no_subject(doc, op, scene, &name, engine, made.frames, video)
                    .or_else(|e| fall_back(doc, op, &name, e));
            }
            let imported = crate::media_import::import_for_project(
                svc,
                &job.target,
                Some(&made_name),
                Some(doc.id.clone()),
            )
            .await;
            let _ = std::fs::remove_dir_all(&work);
            let imported = imported.map_err(|e| e.to_string())?;
            let facts = json!({
                "format": CUTOUT_FORMAT, "mediaId": imported.record.id, "engine": engine,
                "frames": made.frames, "empty": made.empty, "soft": made.soft,
                "fps": job.fps, "boxes": made.boxes.iter().map(|(i, b)| json!([i, b])).collect::<Vec<_>>(),
                "seconds": round(started.elapsed().as_secs_f64(), 1),
                "credit": if engine == "subject" { "Apple Vision VNGenerateForegroundInstanceMaskRequest (macOS)" } else { "Apple Vision VNGeneratePersonSegmentationRequest (macOS)" },
            });
            std::fs::create_dir_all(&cache_dir).map_err(|e| e.to_string())?;
            let temp = cache_dir.join(format!(".{key}.tmp"));
            if std::fs::write(&temp, format!("{facts}\n")).is_ok() {
                let _ = std::fs::rename(&temp, &saved_path);
            }
            prune(&cache_dir, MAX_CACHED_CUTOUTS);
            (facts, imported.record, false)
        }
    };
    drop(_turn);

    let new_media =
        uploaded(&copy_record).ok_or("The cut-out's library record could not be read.")?;
    let mut media_by_id = HashMap::new();
    if let Some(prev) = record.as_ref().and_then(uploaded) {
        media_by_id.insert(prev.id.clone(), prev);
    }
    media_by_id.insert(new_media.id.clone(), new_media.clone());
    let ctx = OperationContext {
        media_by_id,
        ..Default::default()
    };

    // A copy of the layer right above it, then its new file, name and look.
    let chosen = HashMap::from([(layer_id.to_string(), cutout_id.clone())]);
    let copied = duplicate_layers(doc, scene_id, &[layer_id.to_string()], Some(&chosen))
        .map_err(|e| e.to_string())?;
    let mut next = copied.document;
    let copy_id = copied
        .root_ids
        .first()
        .cloned()
        .ok_or("The layer could not be copied.")?;
    let fps_used = facts["fps"].as_f64().unwrap_or(30.0);
    let shown: Vec<(f64, [f64; 4])> = facts["boxes"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    let index = row[0].as_f64()?;
                    let b = row[1].as_array()?;
                    let b: Vec<f64> = b.iter().filter_map(Value::as_f64).collect();
                    let time = if video {
                        kino_anim::playback::media_scene_time(layer, index / fps_used)?
                    } else {
                        0.0
                    };
                    (b.len() == 4).then(|| (time, [b[0], b[1], b[2], b[3]]))
                })
                .collect()
        })
        .unwrap_or_default();
    let mut shown = shown;
    shown.sort_by(|a, b| a.0.total_cmp(&b.0));
    let subject = (output != Output::Matte && !shown.is_empty())
        .then(|| subject_report(layer, &shown, scene));
    let mut glow_kept = false;
    if let Some(s) = next.scenes.iter_mut().find(|s| s.id == scene_id)
        && let Some(copy) = s.layers.iter_mut().find(|l| l.id == copy_id)
    {
        let mut value = serde_json::to_value(&*copy).map_err(|e| e.to_string())?;
        let obj = value.as_object_mut().ok_or("The copy is not a layer.")?;
        obj.insert("cutoutOf".into(), json!(layer_id));
        obj.insert("cutoutEngine".into(), json!(engine));
        obj.insert("cutoutOutput".into(), json!(output.name()));
        if let Some((share, path, _)) = &subject {
            obj.insert("subjectBox".into(), json!(share));
            obj.insert("subjectPath".into(), json!(path));
        }
        let for_move = op.get("forMove").filter(|v| !v.is_null()).cloned();
        let drops: Vec<&str> = match (&for_move, output) {
            (Some(_), _) => MOVE_DROPS.to_vec(),
            (None, Output::Subject) => vec!["glow"],
            _ => Vec::new(),
        };
        if let Some(Value::Array(animations)) = obj.get_mut("animations") {
            let before = animations.len();
            animations.retain(|a| {
                !(a["kind"] == "effect" && a["effect"].as_str().is_some_and(|e| drops.contains(&e)))
            });
            glow_kept = for_move.is_none() && animations.len() < before;
        }
        if let Some(for_move) = for_move {
            obj.insert("cutoutFor".into(), for_move);
        }
        *copy = serde_json::from_value(value).map_err(|e| e.to_string())?;
    }
    let mut properties = json!({ "name": cutout_name, "blur": 0, "shadow": null, "isMask": false });
    if output == Output::Subject {
        if let Some(log) = &layer.log {
            properties["log"] = json!(log);
        }
    } else if layer.log.is_some() {
        properties["log"] = Value::Null;
    }
    if output != Output::Matte {
        properties["allowOverlap"] = json!(true);
    }
    let mut steps = vec![
        json!({ "type": "replace_media", "sceneId": scene_id, "layerId": copy_id, "mediaId": new_media.id }),
        json!({ "type": "update_layer", "sceneId": scene_id, "layerId": copy_id, "properties": properties }),
    ];
    if let Some(reference) = reference {
        if behind {
            steps.push(json!({ "type": "move_layers", "sceneId": scene_id, "layerIds": [reference], "position": "above", "referenceId": layer_id }));
        }
        steps.push(json!({ "type": "move_layers", "sceneId": scene_id, "layerIds": [copy_id], "position": "above", "referenceId": reference }));
    }
    let applied = apply_operations(&next, &steps, &ctx).map_err(|e| e.to_string())?;
    next = applied.document;

    let frames = facts["frames"].as_u64().unwrap_or(0);
    let empty = facts["empty"].as_u64().unwrap_or(0);
    let mut note = format!(
        "cut_out \"{name}\": \"{cutout_name}\" plays {} ({engine} engine, {output_name}, {frames} frame{s}, {} s{})",
        copy_record
            .name
            .clone()
            .unwrap_or_else(|| made_name.clone()),
        facts["seconds"].as_f64().unwrap_or(0.0),
        if cached { ", cached" } else { "" },
        output_name = output.name(),
        s = if frames == 1 { "" } else { "s" },
    );
    if let Some((_, _, report)) = &subject {
        note.push_str(&format!("; {report}"));
    }
    if let Some(reference) = reference {
        let other = next
            .scenes
            .iter()
            .find(|s| s.id == scene_id)
            .and_then(|s| s.layers.iter().find(|l| l.id == reference))
            .map(|l| label(l).to_string())
            .unwrap_or_else(|| reference.to_string());
        note.push_str(&if behind {
            format!(
                "; \"{other}\" is behind the subject (right above \"{name}\", the cut-out above it)"
            )
        } else {
            format!("; above \"{other}\"")
        });
    }
    let soft = facts["soft"].as_f64().unwrap_or(0.0);
    if engine == "person" && soft > PERSON_SOFT {
        note.push_str(&format!(
            "; {}% of the person is see-through (a silhouette or a dark figure?): engine:\"subject\" may give a solid one",
            (soft * 100.0).round()
        ));
    }
    if empty > 0 {
        note.push_str(&format!(
            "; no {} was found in {empty} of {frames} frames; the layer is empty there",
            if engine == "person" {
                "person"
            } else {
                "subject"
            }
        ));
    }
    if glow_kept {
        note.push_str(&format!(
            "; the glow on \"{name}\" now sits behind the subject (the cut-out has none); add a glow to \"{cutout_name}\" to bloom the subject too"
        ));
    }
    Ok(Reached {
        document: next,
        notes: vec![note],
    })
}

/// A cut-out a move asked for on its own (`optional`, subject left out): with no engine on this
/// computer, no subject in the clip or its file gone, the edit goes on without it and the move
/// falls back (backdrop-flash tints the shot) (`runCutOut`). Any other cut_out is refused.
fn fall_back(doc: &Document, op: &Value, name: &str, error: String) -> Result<Reached, String> {
    if op.get("optional") != Some(&json!(true)) {
        return Err(error);
    }
    let first = error.split('.').next().unwrap_or(&error);
    Ok(Reached {
        document: doc.clone(),
        notes: vec![format!(
            "cut_out \"{name}\": no cut-out made ({first}); the move goes on without it"
        )],
    })
}

/// The run on a blocking thread (it reads and writes pipes for the whole clip).
async fn on_blocking(job: Job) -> Result<(Made, Job), String> {
    tokio::task::spawn_blocking(move || run_cutout(&job).map(|made| (made, job)))
        .await
        .map_err(|e| e.to_string())?
}

/// Vision found no subject: behind keeps the text in front and says so; otherwise a refusal with
/// the next step (`nextStep`).
fn no_subject(
    doc: &Document,
    op: &Value,
    scene: &kino_schema::Scene,
    name: &str,
    engine: &str,
    frames: usize,
    video: bool,
) -> Result<Reached, String> {
    let looked = if engine == "person" {
        "person"
    } else {
        "subject"
    };
    if op.get("behindText") == Some(&json!(true)) {
        let text = op
            .get("referenceId")
            .and_then(Value::as_str)
            .and_then(|id| scene.layers.iter().find(|l| l.id == id))
            .map(|l| label(l).to_string())
            .unwrap_or_else(|| "the text".into());
        return Ok(Reached {
            document: doc.clone(),
            notes: vec![format!(
                "cut_out \"{name}\": no {looked} was found in \"{name}\", so \"{text}\" stays in front"
            )],
        });
    }
    let found = if video {
        format!("Apple Vision found no {looked} in any of its {frames} frames of \"{name}\".")
    } else {
        format!("Apple Vision found no {looked} in the picture of \"{name}\".")
    };
    let next = if engine == "person" {
        " The person engine finds only people; engine:\"subject\" finds any subject."
    } else {
        " Pick a layer whose picture has a clear subject in front of its background (a person, an animal, an object)."
    };
    Err(format!("{found}{next}"))
}

/// The subject's box for the layer and the receipt (`subjectReport`): the share box around every
/// shown frame, up to 24 [t, x0, y0, x1, y1] rows, and the words: box and room in scene pixels.
fn subject_report(
    layer: &Layer,
    shown: &[(f64, [f64; 4])],
    scene: &kino_schema::Scene,
) -> ([f64; 4], Vec<[f64; 5]>, String) {
    let share = [
        shown.iter().map(|s| s.1[0]).fold(f64::INFINITY, f64::min),
        shown.iter().map(|s| s.1[1]).fold(f64::INFINITY, f64::min),
        shown
            .iter()
            .map(|s| s.1[2])
            .fold(f64::NEG_INFINITY, f64::max),
        shown
            .iter()
            .map(|s| s.1[3])
            .fold(f64::NEG_INFINITY, f64::max),
    ];
    let count = PATH_SAMPLES.min(shown.len());
    let mut picks: Vec<usize> = (0..count)
        .map(|k| ((k * (shown.len() - 1)) as f64 / (count.max(2) - 1) as f64).round() as usize)
        .collect();
    picks.dedup();
    let path = picks
        .iter()
        .map(|&i| {
            let (t, b) = shown[i];
            [round(t, 3), b[0], b[1], b[2], b[3]]
        })
        .collect();
    let x = (layer.x + share[0] * layer.width).round();
    let y = (layer.y + share[1] * layer.height).round();
    let w = ((share[2] - share[0]) * layer.width).round();
    let h = ((share[3] - share[1]) * layer.height).round();
    let words = format!(
        "subject box [{x}, {y}, {w}, {h}] px, room left {}, right {}, top {}, bottom {}",
        x.max(0.0),
        (scene.width - x - w).round().max(0.0),
        y.max(0.0),
        (scene.height - y - h).round().max(0.0),
    );
    (share, path, words)
}
