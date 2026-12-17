//! The pictures of script layers (Canvas2D drawings, Three.js 3D models, Rive files), drawn by
//! the isolated `kino-script-host` (kino-platform's `WkWebViewScriptHost`, a hidden offscreen
//! WKWebView in a process of its own).
//!
//! The flow for one frame: the compositor asks `StageMedia::script_frame` for a layer at a scene
//! time -> `draw` builds what the script's `draw(frame)` receives (as the original's `frameFor`)
//! -> a frame drawn before comes from the cache -> else one job goes to the host thread, which
//! mounts the script again only when its text, size or files changed, draws the frame and hands
//! the RGBA pixels back.
//!
//! One host thread and one host process serve the whole app (the stage, look, check, render).
//! The thread is never the window's; the process quits after a quiet minute, so an idle app runs
//! nothing. The same time always gives the same picture: the host fixes the clock and the random
//! numbers per frame.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, SystemTime};

use kino_platform::{
    DrawFrameRequest, DrawFrameResult, MountScriptRequest, PlatformError, ScriptHost,
    ScriptHostConfig, WkWebViewScriptHost,
};
use kino_render_gpu::{ExternalRgbaFrame, ScriptFrameAsk};
use kino_schema::{Layer, Scene};
use kino_store::{MediaLibrary, parse_media_source};
use lru::LruCache;
use serde_json::{Map, Value, json};

/// Drawn frames kept in memory, oldest use dropped first. Keyed by the script, its size, its
/// files and the whole frame it was given (time and values), so a changed layer never hits.
const CACHE_BYTES: usize = 96 * 1024 * 1024;
/// The host process quits after this long without a frame to draw.
const IDLE_CLOSE: Duration = Duration::from_secs(60);
/// A script draws at most this many pixels per layer pixel (the original's MAX_PIXEL_RATIO).
const MAX_PIXEL_RATIO: f64 = 8.0;

/// What a script layer needs beyond its render node, read once per document (`StageMedia::prepare`).
#[derive(Clone, Debug, Default)]
pub(crate) struct ScriptLayer {
    name: String,
    inputs: Vec<Value>,
    /// Stretches of the scene its Hide and Show operations hide.
    hidden: Vec<(f64, f64)>,
    scene_duration: f64,
    /// Model and Rive inputs: key, file, and the file's size and modified time.
    files: Vec<(String, PathBuf, u64, Option<SystemTime>)>,
    /// Why it cannot be drawn here, said instead of drawing.
    refused: Option<String>,
}

impl ScriptLayer {
    pub(crate) fn of(layer: &Layer, scene: &Scene, library: &MediaLibrary) -> Self {
        let inputs = layer.inputs.clone().unwrap_or_default();
        let value_of = |key: &str| {
            layer
                .values
                .as_ref()
                .and_then(|values| values.get(key))
                .and_then(Value::as_str)
                .filter(|src| !src.is_empty())
                .map(str::to_string)
        };
        let mut files = Vec::new();
        let mut refused = None;
        for input in &inputs {
            let key = input.get("key").and_then(Value::as_str).unwrap_or_default();
            let kind = input
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let Some(src) = value_of(key) else {
                continue;
            };
            match kind {
                "model" | "rive" => {
                    let Some(media) = parse_media_source(&src) else {
                        refused = Some(format!("{src} is not a file in kino's media library"));
                        continue;
                    };
                    let path = library.media_path(&media.id);
                    match std::fs::metadata(&path) {
                        Ok(facts) => {
                            files.push((key.to_string(), path, facts.len(), facts.modified().ok()))
                        }
                        Err(_) => {
                            refused = Some(format!("{src} is missing from kino's media library"));
                        }
                    }
                }
                "image" | "video" => {
                    refused = Some(format!(
                        "its {kind} input \"{key}\" cannot be drawn by this kino yet (Canvas2D, 3D model and Rive inputs can)"
                    ));
                }
                _ => {}
            }
        }
        Self {
            name: layer.name.clone(),
            inputs,
            hidden: kino_anim::evaluate::hidden_ranges(&layer.animations, scene.duration),
            scene_duration: scene.duration,
            files,
            refused,
        }
    }
}

/// The layer's picture for `ask`: from the cache, or drawn by the script host.
pub(crate) fn draw(
    layer: &ScriptLayer,
    ask: &ScriptFrameAsk<'_>,
) -> Result<ExternalRgbaFrame, String> {
    if let Some(reason) = &layer.refused {
        return Err(reason.clone());
    }
    let ratio = (ask.pixel_ratio.clamp(0.05, MAX_PIXEL_RATIO) * 1000.0).round() / 1000.0;
    let frame = frame_for(layer, ask);
    let mut mount_hash = DefaultHasher::new();
    (ask.script, &layer.name, ratio.to_bits()).hash(&mut mount_hash);
    (ask.width.to_bits(), ask.height.to_bits()).hash(&mut mount_hash);
    for (key, _, size, modified) in &layer.files {
        (key, size, modified).hash(&mut mount_hash);
    }
    let mount_key = mount_hash.finish();
    let mut frame_hash = DefaultHasher::new();
    (mount_key, frame.to_string()).hash(&mut frame_hash);
    let frame_key = frame_hash.finish();

    if let Some(done) = cache().get(&frame_key) {
        return Ok(done.clone());
    }
    let (reply, answer) = mpsc::sync_channel(1);
    let job = Job {
        mount_key,
        mount: MountSpec {
            script: ask.script.to_string(),
            width: ask.width,
            height: ask.height,
            pixel_ratio: ratio,
            name: layer.name.clone(),
            files: layer
                .files
                .iter()
                .map(|(key, path, ..)| (key.clone(), path.clone()))
                .collect(),
        },
        frame,
        reply,
    };
    host_thread()?
        .send(job)
        .map_err(|_| "the script host stopped".to_string())?;
    let drawn = answer
        .recv()
        .map_err(|_| "the script host stopped".to_string())??;
    let picture = ExternalRgbaFrame {
        width: drawn.width,
        height: drawn.height,
        rgba: Arc::new(drawn.rgba),
        // WebGL's own pixels are premultiplied; a 2D canvas reads back straight.
        premultiplied: drawn.readback == "readPixels",
        content_hash: frame_key,
    };
    cache().put(frame_key, &picture);
    Ok(picture)
}

/// What the script's `draw(frame)` receives (the original's `frameFor`): seconds since the layer
/// last showed, the length of that stretch, the progress through it, the input values at this
/// time (colors as {r, g, b, a, css}) and the layer's size.
fn frame_for(layer: &ScriptLayer, ask: &ScriptFrameAsk<'_>) -> Value {
    let total = if layer.scene_duration > 0.0 {
        layer.scene_duration
    } else {
        ask.time.max(0.0)
    };
    let (start, end) = visible_stretch(&layer.hidden, ask.time, total);
    let duration = (end - start).max(0.0);
    let time = (ask.time - start).max(0.0);
    let progress = if duration > 0.0 {
        (time / duration).clamp(0.0, 1.0)
    } else {
        1.0
    };
    // A script without declared inputs gets the layer's values as they are.
    let mut values = Map::new();
    if layer.inputs.is_empty()
        && let Some(given) = ask.values.as_object()
    {
        values = given.clone();
    }
    for input in &layer.inputs {
        let key = input.get("key").and_then(Value::as_str).unwrap_or_default();
        let Some(value) = ask.values.get(key) else {
            continue;
        };
        let color = input.get("type").and_then(Value::as_str) == Some("color");
        let value = match value.as_str() {
            Some(hex) if color => color_value(hex),
            _ => value.clone(),
        };
        values.insert(key.to_string(), value);
    }
    json!({
        "time": time,
        "duration": duration,
        "progress": progress,
        "values": values,
        "width": ask.width,
        "height": ask.height,
    })
}

/// The visible stretch of the scene that holds `time`: Hide and Show operations split the scene.
fn visible_stretch(hidden: &[(f64, f64)], time: f64, total: f64) -> (f64, f64) {
    let mut stretches = Vec::new();
    let mut from = 0.0_f64;
    for &(start, end) in hidden {
        if start > from {
            stretches.push((from, start));
        }
        from = from.max(end);
    }
    if from < total || stretches.is_empty() {
        stretches.push((from, from.max(total)));
    }
    stretches
        .iter()
        .find(|(start, end)| time >= *start && time < *end)
        .or_else(|| stretches.iter().rfind(|(start, _)| *start <= time))
        .copied()
        .unwrap_or(stretches[0])
}

/// A #RRGGBB or #RRGGBBAA color as {r, g, b, a, css}, channels 0 to 1.
fn color_value(hex: &str) -> Value {
    let digits = hex.trim_start_matches('#');
    let channel = |at: usize| {
        digits
            .get(at..at + 2)
            .and_then(|pair| u8::from_str_radix(pair, 16).ok())
            .map_or(0.0, |byte| f64::from(byte) / 255.0)
    };
    let (r, g, b) = (channel(0), channel(2), channel(4));
    let a = if digits.len() == 8 { channel(6) } else { 1.0 };
    let byte = |value: f64| (value * 255.0).round() as u8;
    let alpha = (a * 1000.0).round() / 1000.0;
    json!({
        "r": r, "g": g, "b": b, "a": a,
        "css": format!("rgb({} {} {} / {alpha})", byte(r), byte(g), byte(b)),
    })
}

// ------------------------------------------------------------- the frame cache

struct FrameCache {
    entries: LruCache<u64, ExternalRgbaFrame>,
    bytes: usize,
}

impl FrameCache {
    fn get(&mut self, key: &u64) -> Option<ExternalRgbaFrame> {
        self.entries.get(key).cloned()
    }

    fn put(&mut self, key: u64, frame: &ExternalRgbaFrame) {
        self.bytes += frame.rgba.len();
        if let Some((_, old)) = self.entries.push(key, frame.clone()) {
            self.bytes -= old.rgba.len();
        }
        while self.bytes > CACHE_BYTES
            && let Some((_, old)) = self.entries.pop_lru()
        {
            self.bytes -= old.rgba.len();
        }
    }
}

fn cache() -> std::sync::MutexGuard<'static, FrameCache> {
    static CACHE: OnceLock<Mutex<FrameCache>> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            Mutex::new(FrameCache {
                entries: LruCache::unbounded(),
                bytes: 0,
            })
        })
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

// ------------------------------------------------------------- the host thread

struct MountSpec {
    script: String,
    width: f64,
    height: f64,
    pixel_ratio: f64,
    name: String,
    files: Vec<(String, PathBuf)>,
}

impl MountSpec {
    fn request(self) -> Result<MountScriptRequest, String> {
        let side = |value: f64| value.round().max(1.0) as u32;
        let mut request = MountScriptRequest::new(self.script, side(self.width), side(self.height));
        request.pixel_ratio = self.pixel_ratio;
        request.name = self.name;
        for (key, path) in self.files {
            let bytes = std::fs::read(&path)
                .map_err(|error| format!("{} could not be read: {error}", path.display()))?;
            request.models.insert(key, bytes);
        }
        Ok(request)
    }
}

struct Job {
    mount_key: u64,
    mount: MountSpec,
    frame: Value,
    reply: SyncSender<Result<DrawFrameResult, String>>,
}

/// The one thread that talks to the script host, started on first use. An error when this kino
/// has no `kino-script-host`.
fn host_thread() -> Result<&'static Sender<Job>, String> {
    static THREAD: OnceLock<Result<Sender<Job>, String>> = OnceLock::new();
    THREAD
        .get_or_init(|| {
            let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
            let binary = WkWebViewScriptHost::discover_binary(Some(&root)).ok_or_else(|| {
                "this kino has no kino-script-host to run scripts (build the app with scripts/package-macos-app.sh)".to_string()
            })?;
            let libs = WkWebViewScriptHost::discover_libs(Some(&root))
                .unwrap_or_else(|| root.join("dist/script-libraries"));
            let config = ScriptHostConfig::new(binary, libs);
            let (tx, rx) = mpsc::channel::<Job>();
            std::thread::Builder::new()
                .name("kino-script-host".to_string())
                .spawn(move || serve(&rx, config))
                .map_err(|error| format!("the script host could not start: {error}"))?;
            Ok(tx)
        })
        .as_ref()
        .map_err(Clone::clone)
}

fn serve(jobs: &mpsc::Receiver<Job>, config: ScriptHostConfig) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            while let Ok(job) = jobs.recv() {
                let _ = job
                    .reply
                    .send(Err(format!("the script host could not start: {error}")));
            }
            return;
        }
    };
    let host = WkWebViewScriptHost::new(config);
    let mut mounted: Option<u64> = None;
    // The last script that would not mount, and why: said again without loading it each frame.
    let mut refused: Option<(u64, String)> = None;
    let mut running = false;
    loop {
        let job = match jobs.recv_timeout(IDLE_CLOSE) {
            Ok(job) => job,
            Err(RecvTimeoutError::Timeout) => {
                if running {
                    let _ = runtime.block_on(host.shutdown());
                    (running, mounted) = (false, None);
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };
        running = true;
        if let Some((key, reason)) = &refused
            && *key == job.mount_key
        {
            let _ = job.reply.send(Err(reason.clone()));
            continue;
        }
        let time = job.frame.get("time").and_then(Value::as_f64).unwrap_or(0.0);
        let mut request = Some(job.mount);
        let mut drawn = Err(String::new());
        // A host that quit or was restarted has nothing mounted: mount again once and redraw.
        for _ in 0..2 {
            if mounted != Some(job.mount_key) {
                mounted = None;
                let Some(spec) = request.take() else {
                    break;
                };
                let made = match spec.request() {
                    Ok(made) => runtime
                        .block_on(host.mount(made))
                        .map_err(|e| said(e, None)),
                    Err(error) => Err(error),
                };
                if let Err(reason) = made {
                    refused = Some((job.mount_key, reason.clone()));
                    drawn = Err(reason);
                    break;
                }
                mounted = Some(job.mount_key);
            }
            drawn = runtime
                .block_on(host.draw(draw_request(&job.frame, time)))
                .map_err(|e| said(e, Some(time)));
            if drawn.is_ok() {
                break;
            }
            mounted = None;
        }
        let _ = job.reply.send(drawn);
    }
    let _ = runtime.block_on(host.shutdown());
}

fn draw_request(frame: &Value, time: f64) -> DrawFrameRequest {
    let number = |key: &str| frame.get(key).and_then(Value::as_f64);
    let size = |value: Option<f64>| value.unwrap_or(1.0).round().max(1.0) as u32;
    let mut draw = DrawFrameRequest::new(
        time,
        number("duration").unwrap_or(0.0),
        30.0,
        size(number("width")),
        size(number("height")),
    );
    if let Some(values) = frame.get("values").and_then(Value::as_object) {
        draw.values = values.clone();
    }
    if let Some(progress) = number("progress") {
        draw.progress = progress;
    }
    draw
}

/// The host's error as a plain sentence, with the frame's time when it failed drawing.
fn said(error: PlatformError, time: Option<f64>) -> String {
    let text = match error {
        PlatformError::Platform(message) => message,
        PlatformError::Timeout { context, .. } => context,
        other => other.to_string(),
    };
    match time {
        Some(time) if !text.contains(" at ") => format!("{text} at {time:.2} s"),
        _ => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_counts_from_the_stretch_the_layer_shows_in() {
        let layer = ScriptLayer {
            inputs: vec![
                json!({"key": "tint", "type": "color"}),
                json!({"key": "speed", "type": "number"}),
            ],
            hidden: vec![(0.0, 1.0)],
            scene_duration: 5.0,
            ..ScriptLayer::default()
        };
        let values = json!({"tint": "#ff000080", "speed": 2});
        let ask = ScriptFrameAsk {
            layer_id: "s",
            script: "",
            time: 2.0,
            width: 100.0,
            height: 50.0,
            pixel_ratio: 1.0,
            values: &values,
        };
        let frame = frame_for(&layer, &ask);
        assert_eq!(frame["time"], json!(1.0));
        assert_eq!(frame["duration"], json!(4.0));
        assert_eq!(frame["progress"], json!(0.25));
        assert_eq!(frame["values"]["speed"], json!(2));
        assert_eq!(
            frame["values"]["tint"]["css"],
            json!("rgb(255 0 0 / 0.502)")
        );
    }
}
