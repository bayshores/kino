//! The pictures of script layers (Canvas2D drawings, Three.js 3D models, Rive files), drawn by
//! the isolated `kino-script-host` (kino-platform's `WkWebViewScriptHost`, a hidden offscreen
//! WKWebView in a process of its own).
//!
//! The flow for one frame: the compositor asks `StageMedia::script_frame` for a layer at a scene
//! time -> `draw` builds what the script's `draw(frame)` receives
//! -> a frame drawn before comes from the cache -> else one job goes to the host thread, which
//! mounts the script again only when its text, size or files changed, draws the frame and hands
//! the RGBA pixels back. Image and video inputs go along with the job as the picture their file
//! shows at that time.
//!
//! Check draws them too where nothing else moves ([`CheckScriptPictures`]): a still picture is a
//! held frame, a changing one counts as motion for `held_static`.
//!
//! One host thread and one host process serve the whole app (the stage, look, check, render).
//! The thread is never the window's; the process quits after a quiet minute, so an idle app runs
//! nothing. The same time always gives the same picture: the host fixes the clock and the random
//! numbers per frame.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use kino_platform::{
    DrawFrameRequest, DrawFrameResult, InputPicture, MountScriptRequest, PlatformError, ScriptHost,
    ScriptHostConfig, WkWebViewScriptHost,
};
use kino_quality::script_motion::{SCRIPT_MOTION_STEP, ScriptChanges, ScriptPictures};
use kino_render_gpu::{ExternalRgbaFrame, ScriptFrameAsk};
use kino_schema::{Layer, Scene};
use kino_store::{MediaLibrary, parse_media_source};
use lru::LruCache;
use serde_json::{Map, Value, json};

use crate::stage_media::StageMedia;

/// Drawn frames kept in memory, oldest use dropped first. Keyed by the script, its size, its
/// files and the whole frame it was given (time and values), so a changed layer never hits.
const CACHE_BYTES: usize = 96 * 1024 * 1024;
/// The host process quits after this long without a frame to draw.
const IDLE_CLOSE: Duration = Duration::from_secs(60);
/// A script draws at most this many pixels per layer pixel (the original's MAX_PIXEL_RATIO).
const MAX_PIXEL_RATIO: f64 = 8.0;

/// An image or video input: the script gets its picture at each frame's time.
#[derive(Clone, Debug, Hash)]
struct Film {
    key: String,
    src: String,
    is_video: bool,
    /// The file's second (its bits) that the layer's own second 0 shows.
    from: u64,
    /// The file's size and modified time.
    file: (u64, Option<SystemTime>),
}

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
    /// Image and video inputs.
    films: Vec<Film>,
    /// The layer itself when it stands in a filmed place: its camera changes from frame to frame.
    filmed: Option<Layer>,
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
        let (mut files, mut films) = (Vec::new(), Vec::new());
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
                "model" if [".stl", ".obj"].iter().any(|ending| src.ends_with(ending)) => {
                    refused = Some(format!(
                        "its model input \"{key}\" is {src}, and a script layer's 3D library reads only .glb models. A GPU program takes this file: models:{{thing:\"{src}\"}}"
                    ));
                }
                "model" | "rive" | "image" | "video" => {
                    let Some(media) = parse_media_source(&src) else {
                        refused = Some(format!("{src} is not a file in kino's media library"));
                        continue;
                    };
                    let path = library.media_path(&media.id);
                    match std::fs::metadata(&path) {
                        Ok(facts) if matches!(kind, "image" | "video") => {
                            let from = input.get("from").and_then(Value::as_f64).unwrap_or(0.0);
                            films.push(Film {
                                key: key.to_string(),
                                src,
                                is_video: kind == "video",
                                from: from.max(0.0).to_bits(),
                                file: (facts.len(), facts.modified().ok()),
                            });
                        }
                        Ok(facts) => {
                            files.push((key.to_string(), path, facts.len(), facts.modified().ok()))
                        }
                        Err(_) => {
                            refused = Some(format!("{src} is missing from kino's media library"));
                        }
                    }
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
            films,
            filmed: (layer.pin.as_ref())
                .is_some_and(|p| p.camera.is_some())
                .then(|| layer.clone()),
            refused,
        }
    }
}

/// The layer's picture for `ask`: from the cache, or drawn by the script host.
pub(crate) fn draw(
    layer: &ScriptLayer,
    ask: &ScriptFrameAsk<'_>,
    media: &StageMedia,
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
    (mount_key, frame.to_string(), &layer.films).hash(&mut frame_hash);
    let frame_key = frame_hash.finish();

    if let Some(done) = cache().get(&frame_key) {
        return Ok(done.clone());
    }
    let time = frame["time"].as_f64().unwrap_or(0.0);
    let mut pictures = Vec::new();
    for film in &layer.films {
        let owner = format!("{} {}", ask.layer_id, film.key);
        let at = f64::from_bits(film.from) + time;
        let shown = media.input_picture(&owner, &film.src, film.is_video, at)?;
        pictures.push(InputPicture {
            key: film.key.clone(),
            size: (shown.width, shown.height),
            stamp: shown.content_hash,
            rgba: shown.rgba,
        });
    }
    let (reply, answer) = mpsc::sync_channel(1);
    let job = Job {
        pictures,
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
            bytes: Vec::new(),
        },
        frame,
        limit_ms: None,
        reply,
    };
    let lane = {
        static LANES: Mutex<Lanes> = Mutex::new(Lanes([(0, 0); HOSTS]));
        let mut lanes = LANES.lock().unwrap_or_else(PoisonError::into_inner);
        lanes.pick(mount_key)
    };
    host_thread(lane)?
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

/// One picture of a script that is no layer (`make_sound` reads its samples from it), with its
/// files' bytes and its own time limit. Not kept.
pub(crate) fn draw_once(
    script: String,
    (width, height): (u32, u32),
    bytes: Vec<(String, Vec<u8>)>,
    limit_ms: u64,
) -> Result<DrawFrameResult, String> {
    let mut hash = DefaultHasher::new();
    (&script, width, height, &bytes).hash(&mut hash);
    let (reply, answer) = mpsc::sync_channel(1);
    let job = Job {
        pictures: Vec::new(),
        mount_key: hash.finish(),
        mount: MountSpec {
            script,
            width: f64::from(width),
            height: f64::from(height),
            pixel_ratio: 1.0,
            name: String::new(),
            files: Vec::new(),
            bytes,
        },
        frame: json!({ "time": 0, "duration": 0, "width": width, "height": height }),
        limit_ms: Some(limit_ms),
        reply,
    };
    let stopped = || "the script host stopped".to_string();
    // Several at once take a host each; one by itself takes the first, which layers use too.
    static BUSY: [AtomicUsize; HOSTS] = [const { AtomicUsize::new(0) }; HOSTS];
    let free = (0..HOSTS).min_by_key(|k| BUSY[*k].load(Ordering::Relaxed));
    let lane = free.unwrap_or(0);
    BUSY[lane].fetch_add(1, Ordering::Relaxed);
    let drawn = host_thread(lane).and_then(|host| {
        host.send(job).map_err(|_| stopped())?;
        answer.recv().map_err(|_| stopped())?
    });
    BUSY[lane].fetch_sub(1, Ordering::Relaxed);
    drawn
}

// ------------------------------------------------------------- whether a script layer's picture changes

/// A small picture is enough to see a change: the scene drawn 320 px wide.
const CHANGE_WIDTH: f64 = 320.0;
/// A picture changed when at least this share of its pixels (and 4 or more) moved by more than
/// CHANGE_LEVEL in a channel: a turn, a step or a fade shows, a rounding difference does not.
const CHANGE_SHARE: f64 = 0.005;
const CHANGE_LEVEL: u8 = 24;
/// How long a check draws before it judges the layers as still.
const PICTURE_CHANGE: Duration = Duration::from_secs(5);

/// Draws script layers for check's `held_static` (the original's `scriptPictureChanges`), with the
/// shared host and frame cache, so a check of the same revision draws nothing again.
pub(crate) struct CheckScriptPictures {
    media: Arc<MediaLibrary>,
    /// Set when a drawing did not finish in time: that answer is not kept.
    unfinished: AtomicBool,
}

impl CheckScriptPictures {
    pub(crate) fn new(media: Arc<MediaLibrary>) -> Self {
        Self {
            media,
            unfinished: AtomicBool::new(false),
        }
    }

    /// Whether some drawing for this call did not finish (the check's answer is then not kept).
    pub(crate) fn unfinished(&self) -> bool {
        self.unfinished.load(Ordering::Relaxed)
    }
}

impl ScriptPictures for CheckScriptPictures {
    fn changes(&self, scene: &Scene, layer_ids: &[String], times: &[f64]) -> Option<ScriptChanges> {
        let started = Instant::now();
        let width = if scene.width > 0.0 {
            CHANGE_WIDTH.min(scene.width)
        } else {
            CHANGE_WIDTH
        };
        let scale = if scene.width > 0.0 {
            width / scene.width
        } else {
            1.0
        };
        let layers: Vec<(&str, ScriptLayer)> = layer_ids
            .iter()
            .filter_map(|id| {
                let layer = scene.layers.iter().find(|layer| layer.id == *id)?;
                Some((id.as_str(), ScriptLayer::of(layer, scene, &self.media)))
            })
            .collect();
        let films = StageMedia::new(&self.media);
        let mut changes = ScriptChanges::new();
        let mut before: HashMap<&str, (f64, ExternalRgbaFrame)> = HashMap::new();
        for &time in times {
            if started.elapsed() > PICTURE_CHANGE {
                self.unfinished.store(true, Ordering::Relaxed);
                return None;
            }
            let Ok(shown) = kino_anim::evaluate::evaluate_scene(scene, time) else {
                before.clear();
                continue;
            };
            for (id, layer) in &layers {
                let picture = shown
                    .layers
                    .iter()
                    .find(|state| state.id == *id && state.visible)
                    .and_then(|state| {
                        let script = state.script.as_deref().unwrap_or_default();
                        if script.trim().is_empty() {
                            return None;
                        }
                        let values = serde_json::to_value(state.values.clone().unwrap_or_default())
                            .unwrap_or(Value::Null);
                        let size = state.width.max(1.0);
                        let ask = ScriptFrameAsk {
                            layer_id: id,
                            script,
                            time,
                            width: size,
                            height: state.height.max(1.0),
                            pixel_ratio: (size * scale).round().max(1.0) / size,
                            values: &values,
                        };
                        draw(layer, &ask, &films).ok()
                    });
                let Some(picture) = picture else {
                    before.remove(id);
                    continue;
                };
                if let Some((then, last)) = before.get(id)
                    && time - then <= SCRIPT_MOTION_STEP + 0.011
                {
                    changes.entry(id.to_string()).or_default().push((
                        *then,
                        time,
                        picture_changed(last, &picture),
                    ));
                }
                before.insert(id, (time, picture));
            }
        }
        Some(changes)
    }
}

/// Whether two drawn pictures differ (the original's `pictureChanged`).
fn picture_changed(before: &ExternalRgbaFrame, after: &ExternalRgbaFrame) -> bool {
    if before.width != after.width || before.height != after.height {
        return true;
    }
    if before.content_hash == after.content_hash || Arc::ptr_eq(&before.rgba, &after.rgba) {
        return false;
    }
    let pixels = f64::from(before.width) * f64::from(before.height);
    let needed = ((CHANGE_SHARE * pixels).ceil() as usize).max(4);
    let mut count = 0;
    let (before, after) = (
        before.rgba.as_chunks::<4>().0,
        after.rgba.as_chunks::<4>().0,
    );
    for (a, b) in before.iter().zip(after) {
        if a.iter().zip(b).any(|(x, y)| x.abs_diff(*y) > CHANGE_LEVEL) {
            count += 1;
            if count >= needed {
                return true;
            }
        }
    }
    false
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
        let kind = input.get("type").and_then(Value::as_str);
        let color = kind == Some("color");
        let value = match value.as_str() {
            // The host puts the picture in its place.
            _ if matches!(kind, Some("image" | "video")) => Value::Null,
            Some(hex) if color => color_value(hex),
            _ => value.clone(),
        };
        values.insert(key.to_string(), value);
    }
    let mut frame = json!({
        "time": time,
        "duration": duration,
        "progress": progress,
        "values": values,
        "width": ask.width,
        "height": ask.height,
    });
    let filmed = layer.filmed.as_ref();
    if let Some(camera) = filmed.and_then(|l| crate::camera_track::script_camera(l, ask.time)) {
        frame["camera"] = json!(camera);
    }
    frame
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

/// A hex color (3, 4, 6 or 8 digits, `#` optional) as {r, g, b, a, css}, channels 0 to 1. Text
/// that is not a color is black.
fn color_value(hex: &str) -> Value {
    let color = kino_geom::paint::parse_hex_color(&format!("#{}", hex.trim_start_matches('#')))
        .unwrap_or(kino_geom::paint::Rgba::new(0, 0, 0, 255, false));
    let [r, g, b, a] = color.to_f64_array().map(|byte| byte / 255.0);
    let alpha = (a * 1000.0).round() / 1000.0;
    json!({
        "r": r, "g": g, "b": b, "a": a,
        "css": format!("rgb({} {} {} / {alpha})", color.r, color.g, color.b),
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
    /// Files given as bytes already read.
    bytes: Vec<(String, Vec<u8>)>,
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
        request.models.extend(self.bytes);
        Ok(request)
    }
}

struct Job {
    pictures: Vec<InputPicture>,
    mount_key: u64,
    mount: MountSpec,
    frame: Value,
    /// How long loading and one draw may take, when not the usual few seconds.
    limit_ms: Option<u64>,
    reply: SyncSender<Result<DrawFrameResult, String>>,
}

/// How many script hosts run at most, each its own process with one script loaded.
pub(crate) const HOSTS: usize = 3;
/// A host is started afresh after loading this many scripts: a web page never gives back all the
/// memory of a 3D scene it has dropped, and macOS ends a page that holds too much.
const MOST_MOUNTS: usize = 24;

/// Which host draws which layer: the script it holds and when it was last used. A layer keeps
/// its host, so two 3D layers in one scene are not loaded again for every frame.
struct Lanes([(u64, u64); HOSTS]);

impl Lanes {
    fn pick(&mut self, mount_key: u64) -> usize {
        let now = self.0.iter().map(|lane| lane.1).max().unwrap_or(0) + 1;
        let is_held = |lane: &(u64, u64)| lane.0 == mount_key && lane.1 > 0;
        let held = self.0.iter().position(is_held);
        let lane = held.unwrap_or_else(|| (0..HOSTS).min_by_key(|k| self.0[*k].1).unwrap_or(0));
        self.0[lane] = (mount_key, now);
        lane
    }
}

/// The thread that talks to a script host, started on first use. An error when this kino has no
/// `kino-script-host`.
fn host_thread(lane: usize) -> Result<&'static Sender<Job>, String> {
    static THREADS: [OnceLock<Result<Sender<Job>, String>>; HOSTS] =
        [const { OnceLock::new() }; HOSTS];
    THREADS[lane]
        .get_or_init(|| {
            if !cfg!(target_os = "macos") {
                return Err(PlatformError::NotOnThisSystem("running scripts and .riv files").to_string());
            }
            let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
            let binary = WkWebViewScriptHost::discover_binary(Some(&root)).ok_or_else(|| {
                "this kino has no kino-script-host to run scripts (build the app with scripts/package-macos-app.sh)".to_string()
            })?;
            let libs = WkWebViewScriptHost::discover_libs(Some(&root))
                .unwrap_or_else(|| root.join(".local/script-libraries"));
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
    let mut mounts = 0;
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
                if mounts == MOST_MOUNTS {
                    let _ = runtime.block_on(host.shutdown());
                    mounts = 0;
                }
                mounts += 1;
                let made = match spec.request() {
                    Ok(mut made) => {
                        made.setup_ms = job.limit_ms;
                        runtime
                            .block_on(host.mount(made))
                            .map_err(|e| said(e, None))
                    }
                    Err(error) => Err(error),
                };
                if let Err(reason) = made {
                    refused = Some((job.mount_key, reason.clone()));
                    drawn = Err(reason);
                    break;
                }
                mounted = Some(job.mount_key);
            }
            let mut ask = draw_request(&job.frame, time);
            ask.draw_ms = job.limit_ms;
            ask.pictures.clone_from(&job.pictures);
            drawn = runtime
                .block_on(host.draw(ask))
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
    draw.camera = frame.get("camera").cloned();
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
mod call_tests;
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
        assert_eq!(draw_request(&frame, 1.0).camera, None);
        let filmed = json!({ "camera": [1.0, 2.0] });
        assert_eq!(draw_request(&filmed, 1.0).camera, Some(json!([1.0, 2.0])));
        assert_eq!(frame["values"]["speed"], json!(2));
        assert_eq!(
            frame["values"]["tint"]["css"],
            json!("rgb(255 0 0 / 0.502)")
        );
        // Short colors are whole colors: #fff is white, not red.
        assert_eq!(
            color_value("#fff"),
            json!({"r": 1.0, "g": 1.0, "b": 1.0, "a": 1.0, "css": "rgb(255 255 255 / 1)"})
        );
        assert_eq!(color_value("#0f08")["css"], json!("rgb(0 255 0 / 0.533)"));
    }

    #[test]
    fn layers_of_one_scene_keep_their_own_host() {
        let mut lanes = Lanes([(0, 0); HOSTS]);
        let frame = |lanes: &mut Lanes, keys: &[u64]| -> Vec<usize> {
            keys.iter().map(|key| lanes.pick(*key)).collect()
        };
        let first = frame(&mut lanes, &[7, 8, 9]);
        assert_eq!(first, [0, 1, 2]);
        assert_eq!(frame(&mut lanes, &[7, 8, 9]), first);
        // A fourth takes the host used longest ago.
        assert_eq!(frame(&mut lanes, &[10, 8]), [0, 1]);
    }

    #[test]
    fn a_still_script_layer_is_a_held_frame_and_a_moving_one_is_not() {
        let Some(moving) = crate::stage_media::tests::script_scene("Progress") else {
            return;
        };
        let root =
            std::env::temp_dir().join(format!("kino-script-motion-{}", uuid::Uuid::new_v4()));
        let pictures =
            CheckScriptPictures::new(Arc::new(MediaLibrary::open(root.join("media")).unwrap()));
        let held = |document: &kino_schema::Document| {
            let ctx = kino_quality::CheckContext {
                script_pictures: Some(&pictures),
                ..kino_quality::CheckContext::default()
            };
            let options = kino_quality::CheckOptions {
                codes: None,
                pixels: false,
                sample_fps: None,
                reuse_still: true,
            };
            let report =
                kino_quality::check_scene(document, &document.scenes[0], &options, &ctx).unwrap();
            report
                .findings
                .into_iter()
                .find(|f| f.rule == "held_static")
        };
        assert!(held(&moving).is_none());
        // Still for its first 60%, then its color moves again.
        let mut still = moving.clone();
        still.scenes[0].layers[0].script = Some(
            "export default function setup(layer) {\n  const g = layer.canvas.getContext('2d');\n  return (frame) => { g.fillStyle = frame.progress < 0.6 ? 'rgb(0 220 0)' : `rgb(0 220 ${Math.round(frame.progress * 255)})`; g.fillRect(0, 0, layer.width, layer.height); };\n}\n"
                .to_string(),
        );
        let finding = held(&still).expect("a still script layer is a held frame");
        assert_eq!(
            finding.item_id.as_deref(),
            Some(still.scenes[0].layers[0].id.as_str())
        );
        assert!(
            finding.message.contains("\"Progress\" just sits there"),
            "{}",
            finding.message
        );
        assert!(!pictures.unfinished());
        std::fs::remove_dir_all(root).ok();
    }
}
