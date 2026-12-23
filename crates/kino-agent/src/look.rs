//! `look` verb handler. The modes that draw moments of the video (`sheet`, `frame`, `frames`,
//! `zoom`, `strip`, `compare`, `changed`, `variants`, `source`) are in `look_frames`; the others
//! (`board`, `review`, `filmstrip`, `motion`, `grid`, `safe`, `alpha`, `bounds`, `palette`,
//! `audio`, `shots`, `poster`, `proxy`) are here.
//!
//! Backed by `kino_render_gpu::look` + `GpuCompositor` with bounded LRU cache pruning under
//! `<data_dir>/cache/look` via `kino_store::CachePruner`.

use std::collections::HashMap;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use base64::Engine as _;
use chrono::Utc;
use kino_anim::{RenderNode, RenderNodeKind, evaluate_scene};
use kino_audio::decode_file;
use kino_blocks::safe_area;
use kino_render_gpu::ffmpeg_pipe::{RgbaFrameBuffer, probe_media, write_still_image};
use kino_render_gpu::look::{
    CheckProxyManager, CropRect, LookCanvas, LookTile, POSTER_CACHE_BYTES, POSTER_SAMPLES,
    POSTER_WIDTH, PosterGenerator, TILE_LONG_EDGE, ZOOM_EDGE, ZoomGridSpec, compose_sheet,
    compose_strip, compose_zoom, even_times, frames_are_empty, measure_poster_stats, middle_times,
    pick_representative_poster, render_single_frame, tile_size,
};
use kino_render_gpu::shot_detect::{ShotDetectionOptions, StreamingShotDetector};
use kino_render_gpu::{
    CompositorFrameRenderer, FfmpegPipeConfig, GpuCompositor, RenderError, RenderFrameOptions,
};
use kino_schema::{Document, LayerType, Scene};
use kino_store::{AgentCodes, AgentState, CHECK_PROXY_LIMIT_BYTES, CachePruner, MediaLibrary};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::AgentService;
use crate::call_target::{call_scene, need_project, worked_on_scene};
use crate::look_frames::{FRAME_MODES, LookAt, Looked, SEEN_KEY, earlier_look};
use crate::refs::{RefKind, RefResolver, assign_codes};
use crate::stage_media::StageMedia;
use crate::types::{AgentError, CallerContext, ToolResponse};

/// Every `look` mode this app has.
pub const LOOK_MODES: [&str; 30] = [
    "sheet",
    "frame",
    "frames",
    "zoom",
    "strip",
    "compare",
    "changed",
    "variants",
    "source",
    "board",
    "review",
    "filmstrip",
    "motion",
    "sound",
    "grid",
    "safe",
    "alpha",
    "bounds",
    "palette",
    "audio",
    "shots",
    "poster",
    "proxy",
    "viewer",
    "critique",
    "reference",
    "versus",
    "try",
    "heroes",
    "video",
];

/// Render a list of `(time_secs)` samples using `GpuCompositor`.
pub(crate) fn render_times(
    media: &StageMedia,
    doc: &Document,
    scene: &Scene,
    times: &[f64],
    long_edge: u32,
    transparent: bool,
) -> Result<(Vec<RgbaFrameBuffer>, u32, u32), RenderError> {
    let (w, h, _) = tile_size(scene.width, scene.height, long_edge);
    let opts = RenderFrameOptions {
        fps: doc.fps.map(|r| r.as_f64()).unwrap_or(30.0),
        transparent_background: transparent,
        ..RenderFrameOptions::default()
    };

    let mut comp = media.compositor(doc)?;
    let mut renderer =
        CompositorFrameRenderer::new(&mut comp, doc, scene.id.clone(), opts, Some(media));
    let frames = times
        .iter()
        .map(|&t| render_single_frame(&mut renderer, t, scene.width, scene.height, long_edge))
        .collect::<Result<Vec<_>, _>>()?;
    Ok((frames, w, h))
}

/// The scene at `times`, small, without the layers in `hide`.
pub(crate) fn render_hidden(
    media: &StageMedia,
    doc: &Document,
    scene: &Scene,
    times: &[f64],
    long_edge: u32,
    hide: &[String],
) -> Result<Vec<RgbaFrameBuffer>, RenderError> {
    let opts = RenderFrameOptions {
        fps: doc.fps.map(|r| r.as_f64()).unwrap_or(30.0),
        hide: hide.to_vec(),
        ..RenderFrameOptions::default()
    };
    let mut comp = media.compositor(doc)?;
    let mut renderer =
        CompositorFrameRenderer::new(&mut comp, doc, scene.id.clone(), opts, Some(media));
    times
        .iter()
        .map(|&t| render_single_frame(&mut renderer, t, scene.width, scene.height, long_edge))
        .collect()
}

/// Each `(time, long edge)` drawn in order with one renderer (look versus draws its rows at the
/// tile size and again at 640 px for the softness and accent lines).
pub(crate) fn render_sized(
    media: &StageMedia,
    doc: &Document,
    scene: &Scene,
    wanted: &[(f64, u32)],
) -> Result<Vec<RgbaFrameBuffer>, RenderError> {
    let opts = RenderFrameOptions {
        fps: doc.fps.map(|r| r.as_f64()).unwrap_or(30.0),
        ..RenderFrameOptions::default()
    };
    let mut comp = media.compositor(doc)?;
    let mut renderer =
        CompositorFrameRenderer::new(&mut comp, doc, scene.id.clone(), opts, Some(media));
    wanted
        .iter()
        .map(|&(t, edge)| render_single_frame(&mut renderer, t, scene.width, scene.height, edge))
        .collect()
}

/// What the app shows for a sound or video reference: its real waveform, tempo and beats.
#[derive(Debug, Clone, PartialEq)]
pub struct HeardMedia {
    pub duration: f64,
    /// Peaks in `0.0..=1.0`, at most 160.
    pub peaks: Vec<f32>,
    pub bpm: Option<f64>,
    /// Beat times as a share of the duration (`0.0..=1.0`).
    pub beats: Vec<f32>,
}

/// Decodes one media file and measures its waveform, tempo and beats, and keeps the file's
/// `.peaks` from the same decode when none are kept. A media file never changes under its id,
/// so the last 16 answers are kept by id. `None`: no such file, or no sound in it.
pub async fn hear_media(svc: &AgentService, media_id: &str) -> Option<HeardMedia> {
    static HEARD: std::sync::Mutex<Vec<(String, HeardMedia)>> = std::sync::Mutex::new(Vec::new());
    if let Some((_, kept)) = HEARD.lock().ok()?.iter().find(|(id, _)| id == media_id) {
        return Some(kept.clone());
    }
    let path = svc.media().media_path(media_id);
    if !kino_store::is_valid_media_id(media_id) || !path.is_file() {
        return None;
    }
    let heard = tokio::task::spawn_blocking(move || {
        let stereo = decode_file(&path, Some(22_050)).ok()?;
        let rate = f64::from(stereo.sample_rate.max(1));
        let duration = stereo.left.len() as f64 / rate;
        if duration <= 0.0 {
            return None;
        }
        // The file's waveform peaks for the cut list, the timeline and the level checks, from
        // this decode when none are kept yet.
        crate::audio_peaks::keep_decoded(&path, &stereo.left, &stereo.right, stereo.sample_rate);
        let mono: Vec<f32> = stereo
            .left
            .iter()
            .zip(&stereo.right)
            .map(|(l, r)| (l + r) * 0.5)
            .collect();
        let peaks = kino_audio::extract_waveform_peaks(&stereo, 8, 160).peaks;
        let beats = kino_audio_plan::beats::analyze_beats(&mono, rate);
        Some(HeardMedia {
            duration,
            peaks,
            bpm: beats.bpm.filter(|bpm| bpm.is_finite() && *bpm > 0.0),
            beats: beats
                .beats
                .iter()
                .map(|t| (t / duration).clamp(0.0, 1.0) as f32)
                .collect(),
        })
    })
    .await
    .ok()??;
    if let Ok(mut kept) = HEARD.lock() {
        if kept.len() >= 16 {
            kept.remove(0);
        }
        kept.push((media_id.to_string(), heard.clone()));
    }
    Some(heard)
}

/// Part of every list picture's file name. Raise it when the frames a picture is made from
/// change (pictures made before showed an empty video as a white block), so kept pictures are
/// made again; the old files leave with the poster cache's size limit.
const LIST_POSTER_VERSION: u32 = 4;

/// How far into the first scene (0 to 1) a picture made by [`list_poster`] was taken.
pub fn list_poster_share(picture: &std::path::Path) -> Option<f64> {
    let (_, sample) = picture.file_stem()?.to_str()?.rsplit_once("-m")?;
    middle_times(1.0, POSTER_SAMPLES)
        .get(sample.parse::<usize>().ok()?)
        .copied()
}

/// Most cuts [`film_cuts`] gives.
const FILM_CUTS_LIMIT: usize = 120;

/// Where the footage changes in a video built as one scene, in seconds, without its start and
/// end. Empty for a video with a storyboard or more scenes: those name their own shots.
pub fn film_cuts(doc: &Document) -> Vec<f64> {
    let ([scene], None) = (doc.scenes.as_slice(), &doc.board) else {
        return Vec::new();
    };
    // A small picture on top (a logo, an icon) is no shot of its own.
    let half = scene.width * scene.height * 0.5;
    let shots: Vec<_> = kino_quality::variety::footage_shots(scene)
        .into_iter()
        .filter(|shot| {
            let layer = shot.layer;
            layer.width * layer.scale_x.abs() * layer.height * layer.scale_y.abs() >= half
        })
        .collect();
    let mut cuts: Vec<f64> = shots.iter().map(|shot| shot.at).collect();
    // Footage that stops with none after it: a title or a drawing takes over there.
    cuts.extend(shots.iter().map(|shot| shot.end).filter(|end| {
        !shots
            .iter()
            .any(|other| other.at <= end + 0.05 && other.end > end + 0.05)
    }));
    cuts.sort_by(f64::total_cmp);
    let mut last = 0.0;
    cuts.retain(|cut| {
        let far = cut - last >= 0.3 && scene.duration - cut >= 0.3;
        if far {
            last = *cut;
        }
        far
    });
    if cuts.len() > FILM_CUTS_LIMIT {
        cuts.clear();
    }
    cuts
}

/// The picture of a video in the app's videos list: one 320 px JPEG per project revision in
/// the posters cache (16 MiB, oldest files deleted first). The cached file is returned when
/// it exists, so only the first request for a revision renders. The render runs on its own
/// low-priority thread, because the list asks in the background while the person looks at
/// it. `None`: the project has no scene, or every sampled frame is one even color.
pub async fn list_poster(
    svc: &AgentService,
    project_id: &str,
) -> Result<Option<PathBuf>, AgentError> {
    // The cache file name keeps 80 characters: a longer id could share a file with another.
    if project_id.len() > 60 {
        return Ok(None);
    }
    let entry = svc
        .store()
        .get_project_readonly(project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;
    let pruner = CachePruner::new(&svc.config().data_dir);
    let generator = PosterGenerator::new(pruner.posters_dir(), POSTER_CACHE_BYTES);
    let key = format!(
        "list-v{LIST_POSTER_VERSION}-r{}-{project_id}",
        entry.revision
    );
    // The name ends with which sample was picked (`list_poster_share`).
    let key_of = move |sample: usize| format!("{key}-m{sample}");
    let kept = (0..POSTER_SAMPLES)
        .map(|sample| generator.poster_path(&key_of(sample)))
        .find(|path| std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > 0));
    if kept.is_some() {
        return Ok(kept);
    }
    let doc = Arc::clone(&entry.document);
    let Some(scene) = doc.scenes.first().cloned() else {
        return Ok(None);
    };
    let media = StageMedia::new(svc.media());
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("kino-list-poster".to_string())
        .spawn(move || {
            lower_thread_priority();
            let times = middle_times(scene.duration.max(0.1), POSTER_SAMPLES);
            let made = render_times(&media, &doc, &scene, &times, POSTER_WIDTH, false)
                .and_then(|(frames, ..)| {
                    if frames_are_empty(&frames) {
                        return Ok(None);
                    }
                    let stats = (frames.iter().zip(&times).enumerate())
                        .map(|(sample, (frame, time))| measure_poster_stats(frame, sample, *time))
                        .collect::<Result<Vec<_>, _>>()?;
                    let Some(picked) = pick_representative_poster(&stats) else {
                        return Ok(None);
                    };
                    let frame = frames.into_iter().nth(picked.index);
                    let candidates: Vec<_> = frame.map(|f| (picked.time, f)).into_iter().collect();
                    generator.make_from_frames(&key_of(picked.index), &candidates)
                })
                .map_err(AgentError::from);
            let _ = tx.send(made);
        })
        .map_err(|e| AgentError::Internal(format!("poster thread failed to start: {e}")))?;
    rx.await
        .map_err(|e| AgentError::Internal(format!("poster worker failed: {e}")))?
}

/// Long edge of a shot's small picture, in pixels.
pub const SHOT_PICTURE_EDGE: u32 = 160;
/// Part of every shot picture's key. Raise it when the renderer draws the same frame differently.
const SHOT_PICTURE_VERSION: u32 = 1;
const SHOT_PICTURE_QUALITY: u8 = 82;

/// One small picture to make: a moment of a scene, for one place (`slot`) of a shot's card.
#[derive(Debug, Clone, PartialEq)]
pub struct ShotPictureAsk {
    pub shot_id: String,
    pub slot: usize,
    /// Index into `document.scenes`.
    pub scene_index: usize,
    /// Seconds from the start of that scene.
    pub time_secs: f64,
    /// Key of the picture already held for this place, if any.
    pub held_key: Option<String>,
}

/// What became of one asked picture.
#[derive(Debug, Clone, PartialEq)]
pub enum ShotPictureAnswer {
    /// The held picture still shows this moment.
    Unchanged,
    Picture {
        key: String,
        frame: RgbaFrameBuffer,
    },
    /// This moment cannot be drawn (a broken layer, a missing file's error).
    Missing,
}

/// The name of a shot's small picture: a hash of what is on screen at that moment. Moving the
/// shot in time, renaming, sound changes and edits elsewhere in the video keep the name; a
/// change that can be seen gives a new one. The revision is not part of it. `None`: the moment
/// cannot be evaluated.
pub fn shot_picture_key(doc: &Document, scene_index: usize, time_secs: f64) -> Option<String> {
    let scene = doc.scenes.get(scene_index)?;
    let mut tree = kino_anim::build_render_tree(
        doc,
        &scene.id,
        time_secs.max(0.0),
        &kino_anim::RenderTreeOptions::render_default(),
    )
    .ok()?;
    let mut hash = Sha256::new();
    hash.update(format!("v{SHOT_PICTURE_VERSION}-{SHOT_PICTURE_EDGE}"));
    if tree.nodes.iter().any(reads_the_clock) {
        hash.update(tree.time.to_bits().to_le_bytes());
    }
    let fps = doc.fps.map_or(30.0, |fps| fps.as_f64());
    hash.update(fps.to_bits().to_le_bytes());
    (tree.time, tree.duration) = (0.0, 0.0);
    tree.scene_id.clear();
    tree.scene_name.clear();
    tree.audio_tracks.clear();
    keep_what_is_drawn(&mut tree.nodes);
    hash_value(&serde_json::to_value(&tree).ok()?, &mut hash);
    let hex: String = hash.finalize()[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Some(hex)
}

/// Whether what a node draws depends on the time itself, not only on its evaluated values.
fn reads_the_clock(node: &RenderNode) -> bool {
    node.visible
        && (matches!(node.kind, RenderNodeKind::Script { .. })
            || node.procedural.is_some()
            || node.effect_preset.is_some()
            || node.depth_cut.is_some()
            || !node.effects.is_empty()
            || node.children.iter().any(reads_the_clock)
            || node
                .mask
                .as_ref()
                .is_some_and(|mask| reads_the_clock(&mask.mask_node)))
}

/// Drops the layers that are not on screen, and what changes without changing the picture:
/// layer names and sound.
fn keep_what_is_drawn(nodes: &mut Vec<RenderNode>) {
    nodes.retain(|node| {
        node.visible && node.opacity > 0.0 && !matches!(node.kind, RenderNodeKind::Audio)
    });
    for node in nodes {
        node.name.clear();
        if let Some(media) = &mut node.media {
            (media.sound_time, media.volume) = (0.0, 0.0);
            (media.lowpass_hz, media.highpass_hz) = (0.0, 0.0);
        }
        keep_what_is_drawn(&mut node.children);
    }
}

/// Hashes a value with the names of each object in alphabetical order, so the same value always
/// gives the same hash.
fn hash_value(value: &Value, hash: &mut Sha256) {
    match value {
        Value::Object(map) => {
            let mut names: Vec<&String> = map.keys().collect();
            names.sort_unstable();
            hash.update(b"{");
            for name in names {
                hash.update(name.as_bytes());
                hash.update(b":");
                hash_value(&map[name.as_str()], hash);
            }
            hash.update(b"}");
        }
        Value::Array(items) => {
            hash.update(b"[");
            for item in items {
                hash_value(item, hash);
                hash.update(b",");
            }
            hash.update(b"]");
        }
        other => hash.update(other.to_string().as_bytes()),
    }
}

fn shot_picture_file(library: &MediaLibrary, key: &str) -> Option<PathBuf> {
    let pruner = CachePruner::new(library.media_root().parent()?);
    Some(pruner.shot_pictures_dir().join(format!("{key}.jpg")))
}

/// The kept picture under `key`, marked as used now so the oldest unused files go first.
fn kept_shot_picture(library: &MediaLibrary, key: &str) -> Option<RgbaFrameBuffer> {
    let path = shot_picture_file(library, key)?;
    if !path.is_file() {
        return None;
    }
    let Ok(picture) = image::open(&path) else {
        // A damaged file: without it the picture is drawn and kept again.
        let _ = fs::remove_file(&path);
        return None;
    };
    let picture = picture.to_rgba8();
    if let Ok(file) = fs::File::options().append(true).open(&path) {
        let _ = file.set_modified(std::time::SystemTime::now());
    }
    Some(RgbaFrameBuffer::from_rgba_image(picture))
}

/// The folder is measured again after this many new pictures (about 1 MiB of them).
const PRUNE_EVERY: usize = 32;

/// Writes a new picture to the cache. The only place that does, so `cache/shots` stays under its
/// limit: the pictures used longest ago go first.
fn store_shot_picture(library: &MediaLibrary, key: &str, frame: &RgbaFrameBuffer) {
    static WRITTEN: AtomicUsize = AtomicUsize::new(0);
    let Some(path) = shot_picture_file(library, key).filter(|path| !path.is_file()) else {
        return;
    };
    if write_still_image(frame, &path, Some(SHOT_PICTURE_QUALITY)).is_ok()
        && WRITTEN
            .fetch_add(1, Ordering::Relaxed)
            .is_multiple_of(PRUNE_EVERY)
        && let Some(root) = library.media_root().parent()
    {
        let now = Utc::now().timestamp_millis().max(0) as u64;
        let _ = CachePruner::new(root).prune_shot_pictures(None, now);
    }
}

/// Keeps a small picture of the exact moment `ask` names (the stage drew it anyway) and gives
/// its key. `None`: the moment cannot be evaluated.
pub fn keep_shot_picture(
    library: &MediaLibrary,
    doc: &Document,
    ask: &ShotPictureAsk,
    frame: &RgbaFrameBuffer,
) -> Option<String> {
    let key = shot_picture_key(doc, ask.scene_index, ask.time_secs)?;
    store_shot_picture(library, &key, frame);
    Some(key)
}

/// Gives the picture to make now, so the caller can always name the one nearest the playhead.
/// `None` ends the job.
type NextPicture = Box<dyn FnMut() -> Option<ShotPictureAsk> + Send>;
/// Gets each answer.
type PictureMade = Box<dyn FnMut(ShotPictureAsk, ShotPictureAnswer) + Send>;

struct ShotPictureJob {
    doc: Arc<Document>,
    next: NextPicture,
    made: PictureMade,
}

/// Makes the small pictures of a video's shots, one after another on one low-priority thread of
/// its own. The thread waits without work between jobs and ends with the last handle.
#[derive(Clone)]
pub struct ShotPicturePainter {
    jobs: mpsc::Sender<ShotPictureJob>,
}

/// How long the renderer stays in memory with nothing to draw.
const RENDERER_KEPT: Duration = Duration::from_secs(60);

impl ShotPicturePainter {
    pub fn start(library: &MediaLibrary) -> Self {
        let library = library.clone();
        let (jobs, asked) = mpsc::channel();
        let started = std::thread::Builder::new()
            .name("kino-shot-pictures".to_string())
            .spawn(move || paint_shot_pictures(&library, &asked));
        if let Err(error) = started {
            eprintln!("kino: the shot pictures cannot be made: {error}");
        }
        Self { jobs }
    }

    /// Makes the pictures `next` names. One that did not change, or is in the cache
    /// (`cache/shots`, 16 MiB, oldest files deleted first), costs no render.
    pub fn paint(
        &self,
        doc: Arc<Document>,
        next: impl FnMut() -> Option<ShotPictureAsk> + Send + 'static,
        made: impl FnMut(ShotPictureAsk, ShotPictureAnswer) + Send + 'static,
    ) {
        // A thread that did not start drops the job, which tells the caller it is over.
        let _ = self.jobs.send(ShotPictureJob {
            doc,
            next: Box::new(next),
            made: Box::new(made),
        });
    }
}

fn paint_shot_pictures(library: &MediaLibrary, asked: &mpsc::Receiver<ShotPictureJob>) {
    lower_thread_priority();
    // Making a renderer compiles every shader, most of the cost of a short job: it starts with
    // the first picture that needs it and stays for the next jobs.
    let mut compositor: Option<GpuCompositor> = None;
    loop {
        let job = if compositor.is_none() {
            asked.recv().ok()
        } else {
            match asked.recv_timeout(RENDERER_KEPT) {
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    compositor = None;
                    continue;
                }
                job => job.ok(),
            }
        };
        let Some(job) = job else {
            return;
        };
        // One broken picture ends its job, not the thread; its renderer goes too.
        let kept = compositor.take();
        let painted = AssertUnwindSafe(|| paint_shot_picture_job(library, job, kept));
        compositor = catch_unwind(painted).ok().flatten();
    }
}

/// Does one job and gives the renderer back for the next one.
fn paint_shot_picture_job(
    library: &MediaLibrary,
    job: ShotPictureJob,
    mut compositor: Option<GpuCompositor>,
) -> Option<GpuCompositor> {
    let ShotPictureJob {
        doc,
        mut next,
        mut made,
    } = job;
    let media = StageMedia::new(library);
    if let Some(kept) = &mut compositor {
        media.prepare(kept, &doc);
    }
    while let Some(ask) = next() {
        let answer = match shot_picture_key(&doc, ask.scene_index, ask.time_secs) {
            None => ShotPictureAnswer::Missing,
            Some(key) if ask.held_key.as_ref() == Some(&key) => ShotPictureAnswer::Unchanged,
            Some(key) => {
                let frame = kept_shot_picture(library, &key).or_else(|| {
                    let frame = draw_shot_picture(&media, &mut compositor, &doc, &ask)?;
                    store_shot_picture(library, &key, &frame);
                    Some(frame)
                });
                match frame {
                    Some(frame) => ShotPictureAnswer::Picture { key, frame },
                    None => ShotPictureAnswer::Missing,
                }
            }
        };
        made(ask, answer);
    }
    compositor
}

fn draw_shot_picture(
    media: &StageMedia,
    compositor: &mut Option<GpuCompositor>,
    doc: &Document,
    ask: &ShotPictureAsk,
) -> Option<RgbaFrameBuffer> {
    if compositor.is_none() {
        *compositor = Some(media.compositor(doc).ok()?);
    }
    let compositor = compositor.as_mut()?;
    let scene = doc.scenes.get(ask.scene_index)?;
    let options = RenderFrameOptions {
        fps: doc.fps.map_or(30.0, |fps| fps.as_f64()),
        ..RenderFrameOptions::default()
    };
    let mut renderer =
        CompositorFrameRenderer::new(compositor, doc, scene.id.clone(), options, Some(media));
    render_single_frame(
        &mut renderer,
        ask.time_secs,
        scene.width,
        scene.height,
        SHOT_PICTURE_EDGE,
    )
    .ok()
}

/// Background pictures must not compete with the preview or an export for the fast cores.
fn lower_thread_priority() {
    #[cfg(target_os = "macos")]
    // SAFETY: changes the scheduling class of the calling thread only.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
    }
}

/// High enough that small text stays readable; keeps sheets of footage from growing like PNG.
const LOOK_JPEG_QUALITY: u8 = 85;

pub(crate) fn cache_picture(
    data_dir: &Path,
    project_id: &str,
    mode: &str,
    rev: u64,
    frame: &RgbaFrameBuffer,
) -> Result<PathBuf, AgentError> {
    let pruner = CachePruner::new(data_dir);
    let dir = pruner.look_dir().join(project_id);
    let stamp = Utc::now().timestamp_millis();
    let path = dir.join(format!("{mode}-r{rev}-{stamp}.jpg"));
    write_still_image(frame, &path, Some(LOOK_JPEG_QUALITY))?;
    let _ = pruner.prune_look(None, None, stamp.max(0) as u64);
    Ok(path)
}

fn normalize_mode(raw: &str) -> &str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "sheet" | "contact" => "sheet",
        "frame" | "still" => "frame",
        "frames" => "frames",
        "zoom" | "crop" => "zoom",
        "strip" => "strip",
        "compare" | "diff" => "compare",
        "changed" => "changed",
        "variants" => "variants",
        "source" => "source",
        "board" | "storyboard" => "board",
        "review" => "review",
        "filmstrip" => "filmstrip",
        "motion" => "motion",
        "sound" => "sound",
        "grid" => "grid",
        "safe" | "safe-area" => "safe",
        "alpha" | "matte" => "alpha",
        "bounds" | "boxes" => "bounds",
        "palette" | "colors" => "palette",
        "audio" | "waveform" => "audio",
        "shots" | "cuts" => "shots",
        "poster" | "thumb" => "poster",
        "proxy" => "proxy",
        "video" | "watch" => "video",
        _ => raw.trim(),
    }
}

/// Whether this `look` call should return a watch-ready video (input `watch` overrides caller).
fn should_watch_video(caller: &CallerContext, input: &Value) -> bool {
    input
        .get("watch")
        .and_then(Value::as_bool)
        .unwrap_or(caller.watches_video)
}

/// Whether the caller explicitly asked to also draw PNG frame/sheet images alongside video.
fn wants_frames(input: &Value) -> bool {
    input.get("frames").and_then(Value::as_bool) == Some(true)
}

/// Directory holding cached watch-ready preview MP4s (one level under `cache/look`, so
/// `CachePruner::prune_look` bounds total size with oldest-first eviction).
pub(crate) fn watch_cache_dir(data_dir: &Path) -> PathBuf {
    CachePruner::new(data_dir).look_dir().join("watch")
}

fn safe_cache_part(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "item".to_string()
    } else {
        cleaned.chars().take(48).collect()
    }
}

fn watch_cache_hash(project_id: &str, rev: u64, scene_id: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |bytes: &[u8]| {
        for &b in bytes {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    };
    mix(project_id.as_bytes());
    mix(&[0]);
    mix(&rev.to_le_bytes());
    mix(&[0]);
    mix(scene_id.as_bytes());
    hash
}

fn watch_video_path(data_dir: &Path, project_id: &str, rev: u64, scene_id: &str) -> PathBuf {
    let hash = watch_cache_hash(project_id, rev, scene_id);
    watch_cache_dir(data_dir).join(format!(
        "{}-r{}-{}-{hash:016x}.mp4",
        safe_cache_part(project_id),
        rev,
        safe_cache_part(scene_id)
    ))
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{} KB", (bytes + 512) / 1024)
    } else {
        format!("{bytes} B")
    }
}

#[derive(Clone, Debug)]
struct WatchVideoInfo {
    path: PathBuf,
    duration: f64,
    width: u32,
    height: u32,
    has_audio: bool,
    size_bytes: u64,
}

impl WatchVideoInfo {
    fn to_json(&self) -> Value {
        json!({
            "path": self.path.to_string_lossy(),
            "duration": (self.duration * 1000.0).round() / 1000.0,
            "width": self.width,
            "height": self.height,
            "hasAudio": self.has_audio,
            "sizeBytes": self.size_bytes,
        })
    }

    fn summary_line(&self, cached: bool) -> String {
        let audio = if self.has_audio {
            "with audio"
        } else {
            "silent"
        };
        let state = if cached { "cached" } else { "ready" };
        format!(
            "Watch video {state} at {} ({:.1}s, {}x{}, {audio}, {}).",
            self.path.display(),
            self.duration,
            self.width,
            self.height,
            format_bytes(self.size_bytes)
        )
    }
}

fn probe_watch_video(
    path: &Path,
    fallback_dur: f64,
    fallback_w: u32,
    fallback_h: u32,
) -> WatchVideoInfo {
    let size_bytes = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let probed = probe_media(&FfmpegPipeConfig::default(), path).ok();
    WatchVideoInfo {
        path: path.to_path_buf(),
        duration: probed
            .as_ref()
            .and_then(|p| p.duration_secs)
            .filter(|d| d.is_finite() && *d > 0.0)
            .unwrap_or(fallback_dur),
        width: probed.as_ref().and_then(|p| p.width).unwrap_or(fallback_w),
        height: probed.as_ref().and_then(|p| p.height).unwrap_or(fallback_h),
        has_audio: probed.as_ref().is_some_and(|p| p.has_audio),
        size_bytes,
    }
}

async fn ensure_watch_video(
    svc: &AgentService,
    project_id: &str,
    rev: u64,
    doc: Arc<Document>,
    scene: &Scene,
    data_dir: &Path,
) -> Result<(WatchVideoInfo, bool), AgentError> {
    let out_path = watch_video_path(data_dir, project_id, rev, &scene.id);
    let (fallback_w, fallback_h) = crate::render::draft_size(scene);
    let duration = scene.duration.max(0.1);
    if fs::metadata(&out_path).is_ok_and(|m| m.is_file() && m.len() > 0) {
        let info = probe_watch_video(&out_path, duration, fallback_w, fallback_h);
        return Ok((info, true));
    }

    let svc_bg = svc.clone();
    let scene_id = scene.id.clone();
    let out_bg = out_path.clone();
    let data_dir_bg = data_dir.to_path_buf();
    let rendered = tokio::task::spawn_blocking(move || {
        let dir = watch_cache_dir(&data_dir_bg);
        fs::create_dir_all(&dir)?;
        let tmp = dir.join(format!(".watch-{}.mp4", uuid::Uuid::new_v4()));
        let res = crate::render::render_stretch(
            &svc_bg,
            doc,
            &scene_id,
            (0.0, duration),
            &tmp,
            Some(&[]),
        );
        if let Err(err) = res {
            let _ = fs::remove_file(&tmp);
            return Err(AgentError::Internal(format!(
                "Could not render watch video: {err}"
            )));
        }
        kino_store::atomic::move_into_place(&tmp, &out_bg)?;
        let pruner = CachePruner::new(&data_dir_bg);
        let now_ms = Utc::now().timestamp_millis().max(0) as u64;
        let _ = pruner.prune_look(None, None, now_ms);
        Ok::<_, AgentError>(probe_watch_video(&out_bg, duration, fallback_w, fallback_h))
    })
    .await
    .map_err(|e| AgentError::Internal(format!("watch video worker failed: {e}")))??;
    Ok((rendered, false))
}

fn attach_watch_video(answer: &mut ToolResponse, info: &WatchVideoInfo, cached: bool) {
    if let Some(obj) = answer.data.as_object_mut() {
        obj.insert("watchVideo".to_string(), info.to_json());
    }
    let line = info.summary_line(cached);
    if !answer.text.contains(&info.path.display().to_string()) {
        if !answer.text.is_empty() {
            answer.text.push('\n');
        }
        answer.text.push_str(&line);
    }
}

/// Run one `look` mode and write bounded preview images under `data_dir`.
pub async fn handle_look(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let raw_mode = input.get("mode").and_then(Value::as_str).unwrap_or("sheet");
    let mode = normalize_mode(raw_mode);
    if !LOOK_MODES.contains(&mode) {
        return Err(AgentError::InvalidInput(format!(
            "Unknown look mode \"{raw_mode}\". Valid modes: {}.",
            LOOK_MODES.join(", ")
        )));
    }

    let project_id = need_project(svc, input, caller)?;
    let entry = svc
        .store()
        .get_project_readonly(&project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;
    let doc = Arc::clone(&entry.document);
    let rev = entry.revision;
    let state = svc.agent_state().read(&project_id).await?;
    let codes = assign_codes(&state.codes, &doc, &Default::default());
    let scene = call_scene(&doc, &codes, input, worked_on_scene(&doc, &state))?.clone();
    let data_dir = svc.config().data_dir.clone();

    // One warning's spot, marked: its id is what the check's line names.
    if mode == "frame"
        && let Some(id) = input["ref"].as_str().filter(|id| id.contains('@'))
    {
        return Box::pin(crate::attention::look(svc, &project_id, id, input)).await;
    }
    if mode == "proxy" {
        return mode_proxy(svc, &scene, input, &data_dir).await;
    }
    let watch = should_watch_video(caller, input);
    let include_frames = wants_frames(input);
    if mode == "video" {
        let (info, cached) =
            ensure_watch_video(svc, &project_id, rev, Arc::clone(&doc), &scene, &data_dir).await?;
        let data = json!({
            "mode": "video",
            "project": project_id,
            "rev": rev,
            "scene": scene.id,
            "cached": cached,
            "watchVideo": info.to_json(),
        });
        return Ok(ToolResponse::ok(data, info.summary_line(cached)));
    }
    if mode == "viewer" || mode == "critique" {
        let packet = crate::viewer::PacketLook {
            svc,
            project_id: &project_id,
            rev,
            doc,
            scene,
            codes,
            state,
            input,
        };
        return if mode == "viewer" {
            Box::pin(crate::viewer::look_viewer(packet)).await
        } else {
            Box::pin(crate::critique::look_critique(packet)).await
        };
    }
    if mode == "reference" || mode == "versus" {
        let mut answer = if mode == "reference" {
            Box::pin(crate::references::look_reference(
                svc,
                caller,
                &project_id,
                rev,
                &state,
                input,
            ))
            .await?
        } else {
            let look = crate::references::VersusLook {
                svc,
                project_id: &project_id,
                rev,
                doc,
                state: &state,
            };
            if !input["from"].is_null() || !input["to"].is_null() {
                Box::pin(crate::picture_pace::look_running(look, input)).await?
            } else {
                let answer = Box::pin(crate::references::look_versus(look)).await?;
                crate::references::record_versus(svc, &project_id, rev).await?;
                answer
            }
        };
        if mode == "reference" && watch {
            let ref_file = answer
                .data
                .get("ref")
                .and_then(Value::as_str)
                .and_then(|id| crate::references::read_record(&data_dir, id))
                .and_then(|r| r.file)
                .map(PathBuf::from)
                .filter(|p| p.is_file());
            if let Some(video_path) = ref_file {
                let info = probe_watch_video(&video_path, 0.0, 0, 0);
                attach_watch_video(&mut answer, &info, true);
            }
            if !include_frames {
                if let Some(obj) = answer.data.as_object_mut() {
                    obj.remove("path");
                }
                return Ok(answer);
            }
        }
        attach_pictures(&mut answer, input)?;
        return Ok(answer);
    }
    if mode == "try" {
        let mut answer = Box::pin(crate::try_clips::look_try(
            svc,
            &project_id,
            rev,
            &state,
            input,
        ))
        .await?;
        attach_pictures(&mut answer, input)?;
        return Ok(answer);
    }
    if mode == "variants" && !input["ideas"].is_null() {
        let look = crate::idea_sheet::look_ideas(
            svc,
            caller,
            (&project_id, rev, doc),
            &scene,
            &state,
            input,
        );
        let mut answer = Box::pin(look).await?;
        attach_pictures(&mut answer, input)?;
        return Ok(answer);
    }
    if mode == "variants" && !(input["cameras"].is_null() || input["cameras"] == false) {
        let look = crate::scout::look_cameras(svc, &project_id, rev, doc, &scene, input);
        let mut answer = Box::pin(look).await?;
        attach_pictures(&mut answer, input)?;
        return Ok(answer);
    }
    if mode == "variants" && !(input["programs"].is_null() && input["layer"].is_null()) {
        let look = crate::explore::look_programs(svc, &project_id, rev, doc, &scene, &codes, input);
        let mut answer = Box::pin(look).await?;
        attach_pictures(&mut answer, input)?;
        return Ok(answer);
    }
    if mode == "heroes" {
        let mut answer = Box::pin(crate::heroes::look_heroes(
            svc,
            &project_id,
            rev,
            &doc,
            &state,
            input,
        ))
        .await?;
        attach_pictures(&mut answer, input)?;
        return Ok(answer);
    }
    if mode == "review" {
        let watch_only = watch && !include_frames;
        // Render or reuse the watch video BEFORE look_review persists reviews[scene_id] so a
        // failed video render never stamps final-gate review complete.
        let watch_video = if watch {
            Some(
                ensure_watch_video(svc, &project_id, rev, Arc::clone(&doc), &scene, &data_dir)
                    .await?,
            )
        } else {
            None
        };
        let look = crate::review::ReviewLook {
            svc,
            project_id: &project_id,
            rev,
            doc: Arc::clone(&doc),
            scene: scene.clone(),
            codes: &codes,
            state: &state,
            input,
            cli: caller.client.as_deref() == Some("cli"),
            watch_only,
        };
        let mut answer = Box::pin(crate::review::look_review(look)).await?;
        if let Some((info, cached)) = watch_video {
            attach_watch_video(&mut answer, &info, cached);
        }
        if !watch_only {
            attach_pictures(&mut answer, input)?;
        }
        return Ok(answer);
    }
    if mode == "board" {
        let mut answer = Box::pin(crate::board_look::look_board(
            svc,
            &project_id,
            rev,
            &doc,
            &state,
            input,
        ))
        .await?;
        attach_pictures(&mut answer, input)?;
        return Ok(answer);
    }
    let asked_ref = input.get("ref").and_then(Value::as_str);
    if mode == "motion" && asked_ref == Some("lines") {
        return Box::pin(crate::lines_heard::look_lines(
            svc, rev, &doc, &scene, &codes, &state,
        ))
        .await;
    }
    if mode == "motion" && asked_ref == Some("lips") {
        let mut answer = Box::pin(crate::lip_look::look_lips(
            svc,
            &project_id,
            rev,
            &doc,
            &scene,
            &codes,
            input,
        ))
        .await?;
        attach_pictures(&mut answer, input)?;
        return Ok(answer);
    }
    if mode == "sound" || (mode == "motion" && asked_ref == Some("sound")) {
        if let Some(song) = input["layer"].as_str() {
            return crate::sound_map::look_song(svc, rev, &doc, &codes, song).await;
        }
        let mut answer = Box::pin(crate::sound_map::look_sound(
            svc,
            &project_id,
            rev,
            &doc,
            &scene,
            &codes,
            &state,
            mode,
        ))
        .await?;
        attach_pictures(&mut answer, input)?;
        return Ok(answer);
    }
    if mode == "motion" {
        let pace = crate::check::drawn_pace_for(svc, &doc, &scene).await;
        let mut answer = mode_motion(
            svc,
            &project_id,
            rev,
            &doc,
            &scene,
            &codes,
            &state,
            input,
            pace,
        )?;
        attach_pictures(&mut answer, input)?;
        return Ok(answer);
    }
    if mode == "audio" {
        let mut answer = Box::pin(crate::sound_sheet::look_audio(
            svc,
            &project_id,
            rev,
            &doc,
            &scene,
            &codes,
            input,
        ))
        .await?;
        attach_pictures(&mut answer, input)?;
        return Ok(answer);
    }

    let asked = input["scene"].is_string() || input["sceneId"].is_string();
    let stretch = !input["from"].is_null() || !input["to"].is_null();
    if mode == "source" && input["pairs"].as_bool() == Some(true) {
        let mut answer = Box::pin(crate::match_cuts::look_pairs(
            svc,
            &project_id,
            rev,
            &doc,
            &scene,
            &codes,
        ))
        .await?;
        attach_pictures(&mut answer, input)?;
        return Ok(answer);
    }
    if mode == "source"
        && let Some(mut answer) = Box::pin(try_source_inspire(
            svc,
            caller,
            &project_id,
            rev,
            &doc,
            &codes,
            &state,
            input,
        ))
        .await?
    {
        attach_pictures(&mut answer, input)?;
        return Ok(answer);
    }
    if mode == "source" && watch && !include_frames {
        let records = svc.media().read_all_records()?;
        let asked_layer = input["layer"].is_string();
        let found_src = source_clip(
            &doc,
            &codes,
            &records,
            &project_id,
            state.extra.get("footage"),
            mode,
            input,
        )
        .map(|(src, _)| src)
        .or_else(|| {
            if asked_layer {
                None
            } else {
                scene
                    .layers
                    .iter()
                    .find(|l| l.layer_type == LayerType::Video && !l.src.is_empty())
                    .map(|l| l.src.clone())
            }
        });
        if let Some(src) = found_src
            && let Some(video_path) = resolve_media_file(svc, &src)
        {
            let info = probe_watch_video(&video_path, scene.duration.max(0.1), 0, 0);
            let mut answer = ToolResponse::ok(
                json!({ "mode": "source", "rev": rev, "source": video_path }),
                String::new(),
            );
            attach_watch_video(&mut answer, &info, true);
            return Ok(answer);
        }
        // Image layers, missing clips, or scenes without source video fall through to the normal
        // `source` path rather than silently returning the full rendered scene MP4.
    }

    let (scene_shots, shot_unknown_lines) =
        if mode == "sheet" && (asked || stretch || doc.scenes.len() <= 1) {
            let (_, shots, unknown) = crate::review::scene_shots_for(svc, &doc, &scene).await;
            (shots, unknown)
        } else {
            (Vec::new(), Vec::new())
        };
    let older_rev = match mode {
        "compare" => input["rev"].as_u64(),
        "changed" => earlier_look(&state, &doc, &scene, asked)
            .and_then(|(_, look)| look["rev"].as_u64())
            .filter(|seen| *seen != rev),
        _ => None,
    };
    let older = match older_rev {
        Some(older) => svc.store().get_project_revision(&project_id, older).await?,
        None => None,
    };

    // The heroes lines (kept moments only, never a measure): look source of every clip lists the
    // candidates (page 1 of the board says where the picks are in the edit, in board_look).
    let every_clip = mode == "source" && !input["layer"].is_string();
    let records = if mode == "source" {
        svc.media().read_all_records()?
    } else {
        Vec::new()
    };
    // Before them, the shortest lines the clips say, from saved transcripts only.
    let (heard_shown, heard_line) = if every_clip {
        every_clip_heard(
            svc,
            &doc,
            state.brief.as_ref(),
            &records,
            &project_id,
            state.extra.get("footage"),
        )
    } else {
        (Vec::new(), None)
    };
    let heroes = if every_clip {
        let lines = crate::heroes::heroes_lines(svc, &doc, &state, &records, false);
        heard_line
            .into_iter()
            .chain(Box::pin(lines).await)
            .collect()
    } else {
        Vec::new()
    };

    // What a video's own sound says (clipSoundLine), read before drawing: its `sound:` line and
    // the lines heard, for one layer or one file.
    let mut lips = None;
    let source_sound = match source_clip(
        &doc,
        &codes,
        &records,
        &project_id,
        state.extra.get("footage"),
        mode,
        input,
    ) {
        Some((src, muted)) => {
            let asked = input["layer"].as_str().unwrap_or_default();
            lips = Box::pin(crate::lip_look::lip_hint(svc, &doc, &codes, &src, asked)).await;
            let sound = sound_in_time(svc, &doc, state.brief.as_ref(), src).await;
            Some((sound, muted))
        }
        None => None,
    };

    let input_owned = input.clone();
    let mode_str = mode.to_string();
    let pid_owned = project_id.clone();

    let watch_target = (mode == "source" && watch && include_frames)
        .then(|| (Arc::clone(&doc), scene.clone(), data_dir.clone()));

    let media = StageMedia::new(svc.media());
    let (answer, seen) = tokio::task::spawn_blocking(move || {
        let mode = mode_str.as_str();
        let looked = if FRAME_MODES.contains(&mode) {
            LookAt {
                media: &media,
                data_dir: &data_dir,
                project_id: &pid_owned,
                doc: &doc,
                rev,
                scene: &scene,
                codes: &codes,
                state: &state,
                input: &input_owned,
                older: older.as_ref(),
                records: &records,
                heroes: &heroes,
                scene_shots: &scene_shots,
                shot_unknown_lines: &shot_unknown_lines,
            }
            .run(mode)?
        } else {
            let answer = run_visual_look(
                &media,
                &data_dir,
                &pid_owned,
                rev,
                &doc,
                &scene,
                mode,
                &input_owned,
            )?;
            Looked { answer, seen: None }
        };
        let Looked { mut answer, seen } = looked;
        attach_pictures(&mut answer, &input_owned)?;
        let missing = media.problems();
        if !missing.is_empty() {
            answer.text = format!("{}\nNot drawn: {}.", answer.text, missing.join("; "));
        }
        Ok::<_, AgentError>((answer, seen))
    })
    .await
    .map_err(|e| AgentError::Internal(format!("look worker failed: {e}")))??;
    let mut answer = answer;
    if let Some((watch_doc, watch_scene, watch_dir)) = watch_target {
        let (info, cached) =
            ensure_watch_video(svc, &project_id, rev, watch_doc, &watch_scene, &watch_dir).await?;
        attach_watch_video(&mut answer, &info, cached);
    }
    if let Some(((said, text), muted)) = source_sound {
        with_clip_sound(&mut answer, &said, &text, muted);
    }
    if let Some((line, call)) = lips {
        answer.text.push('\n');
        answer.text.push_str(&line);
        answer.next = call.or(answer.next);
    }
    if !heard_shown.is_empty()
        && !input["ref"].is_string()
        && let Some(data) = answer.data.as_object_mut()
    {
        data.insert("heard".to_string(), Value::Array(heard_shown));
    }

    if let Some(seen) = seen
        && let Some(data) = answer.data.as_object_mut()
    {
        // When it looked, so the app can show which turn rendered these frames. Saved in the call's
        // one bookkeeping write (service.rs).
        let mut value = seen.value;
        value["at"] = json!(Utc::now().timestamp_millis());
        data.insert(
            SEEN_KEY.to_string(),
            json!({ "key": seen.key, "value": value }),
        );
    }
    Ok(answer)
}

/// If `look {mode:"source"}` asks for an inspire reference or inspire search result (via `ref`,
/// or via `layer` when it is neither a scene layer nor a media/footage clip), shows it directly:
/// measured references render their frame strips via `look_reference`, while unmeasured search
/// results return their saved metadata and the call to measure or save them.
#[allow(clippy::too_many_arguments)]
async fn try_source_inspire(
    svc: &AgentService,
    caller: &CallerContext,
    project_id: &str,
    rev: u64,
    doc: &Document,
    codes: &AgentCodes,
    state: &AgentState,
    input: &Value,
) -> Result<Option<ToolResponse>, AgentError> {
    let raw_ref = input["ref"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let raw_layer = input["layer"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let candidate = match (raw_ref, raw_layer) {
        (Some(r), None) => r,
        (None, Some(l)) => {
            // Never intercept an existing scene layer, an imported media record, or a footage ref.
            if RefResolver::new(doc, codes)
                .resolve(l, RefKind::Layer)
                .is_ok()
            {
                return Ok(None);
            }
            let records = svc.media().read_all_records().unwrap_or_default();
            if crate::look_frames::record_named_with_footage(
                &records,
                project_id,
                l,
                state.extra.get("footage"),
            )
            .is_some()
            {
                return Ok(None);
            }
            l
        }
        _ => return Ok(None),
    };
    // Footage search results (`F1`, `F1.3`, `clip:<id>`, or a candidate ID present in this
    // project's footage finder list) belong to `footage_sheet`.
    if crate::look_frames::parse_footage_source_ref(candidate).is_some() {
        return Ok(None);
    }
    let is_footage_candidate = state
        .extra
        .get("footage")
        .and_then(|f| f["candidates"].as_array())
        .is_some_and(|list| {
            let clip_form = format!("clip:{candidate}");
            list.iter().any(|c| {
                c["id"].as_str() == Some(candidate) || c["id"].as_str() == Some(clip_form.as_str())
            })
        });
    if is_footage_candidate {
        return Ok(None);
    }
    let saved = crate::references::saved_refs(state);
    let key_match = saved.keys.get(candidate).cloned();
    let extracted = crate::inspire::extract_ref_id(candidate);
    let ref_id = key_match
        .clone()
        .or_else(|| extracted.clone())
        .unwrap_or_else(|| candidate.to_string());
    let data_dir = &svc.config().data_dir;
    let cached = crate::inspire::list_cached_refs(data_dir);
    let cached_match = cached
        .iter()
        .find(|entry| entry["id"].as_str() == Some(ref_id.as_str()))
        .cloned();
    let search_match = find_inspire_search_result(state, &ref_id);
    let is_saved = saved.saved.iter().any(|id| id == &ref_id);
    let looks_inspire = key_match.is_some()
        || extracted.is_some()
        || cached_match.is_some()
        || search_match.is_some()
        || is_saved;
    if !looks_inspire {
        return Ok(None);
    }

    // Try rendering the measured reference strips directly when available.
    let mut ref_input = input.clone();
    if let Some(obj) = ref_input.as_object_mut() {
        obj.insert("ref".to_string(), json!(ref_id));
    }
    match Box::pin(crate::references::look_reference(
        svc, caller, project_id, rev, state, &ref_input,
    ))
    .await
    {
        Ok(mut answer) => {
            if let Some(obj) = answer.data.as_object_mut() {
                obj.insert("mode".to_string(), json!("source"));
                obj.insert("sourceKind".to_string(), json!("inspire"));
            }
            Ok(Some(answer))
        }
        Err(err) => {
            // If the reference exists in cached inspire records or recent search results without
            // strips yet, show its metadata directly instead of failing.
            if let Some(entry) = cached_match.or(search_match) {
                let title = entry["title"].as_str().unwrap_or(ref_id.as_str());
                let channel = entry["channel"]
                    .as_str()
                    .or_else(|| entry["uploader"].as_str())
                    .unwrap_or("");
                let duration = entry["duration"].as_f64();
                let url = entry["url"].as_str().unwrap_or("");
                let mut details = Vec::new();
                if !channel.is_empty() {
                    details.push(format!("by {channel}"));
                }
                if let Some(dur) = duration.filter(|d| d.is_finite() && *d > 0.0) {
                    details.push(format!("{}s", crate::look_plan::sec(dur)));
                }
                if is_saved {
                    details.push("saved".to_string());
                }
                if !url.is_empty() {
                    details.push(url.to_string());
                }
                let suffix = if details.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", details.join(", "))
                };
                let next = format!("library {{\"topic\":\"inspire\",\"name\":\"{ref_id}\"}}");
                let text = format!(
                    "source inspire {ref_id} \"{title}\"{suffix}: no frame strips measured yet.\nMeasure its frames: {next}"
                );
                let data = json!({
                    "mode": "source",
                    "sourceKind": "inspire",
                    "rev": rev,
                    "ref": ref_id,
                    "title": title,
                    "saved": is_saved,
                    "entry": entry,
                });
                return Ok(Some(ToolResponse::ok(data, text).with_next(next)));
            }
            Err(err)
        }
    }
}

/// Finds an inspire search result by `ref_id` in the project's recent turns (`found`) or
/// `refSearches` list.
fn find_inspire_search_result(state: &AgentState, ref_id: &str) -> Option<Value> {
    for turn in state.turns.iter().rev() {
        if let Some(found) = turn.extra.get("found").and_then(Value::as_array) {
            for search in found.iter().rev() {
                if let Some(items) = search["items"].as_array()
                    && let Some(hit) = items
                        .iter()
                        .find(|item| item["id"].as_str() == Some(ref_id))
                {
                    return Some(hit.clone());
                }
            }
        }
    }
    if let Some(searches) = state.extra.get("refSearches").and_then(Value::as_array) {
        for search in searches.iter().rev() {
            if let Some(ids) = search["ids"].as_array()
                && ids.iter().any(|id| id.as_str() == Some(ref_id))
            {
                return Some(json!({
                    "id": ref_id,
                    "title": ref_id,
                    "query": search["query"],
                }));
            }
        }
    }
    None
}

/// The video `look source` reads the sound of, with "muted here" (its layer plays at volume 0 in
/// the layer view): the asked layer's file, else a file named by `layer`. None for every clip, a
/// picture or a footage sheet.
fn source_clip(
    doc: &Document,
    codes: &AgentCodes,
    records: &[kino_store::MediaRecord],
    project_id: &str,
    footage: Option<&Value>,
    mode: &str,
    input: &Value,
) -> Option<(String, bool)> {
    let raw = input["layer"].as_str().filter(|_| mode == "source")?;
    if let Ok(id) = RefResolver::new(doc, codes).resolve(raw, RefKind::Layer) {
        let layer = doc
            .scenes
            .iter()
            .flat_map(|scene| &scene.layers)
            .find(|layer| layer.id == id)?;
        let muted = layer.volume == 0.0 && input["times"].is_null();
        return (layer.layer_type == LayerType::Video).then(|| (layer.src.clone(), muted));
    }
    let record = crate::look_frames::record_named_with_footage(records, project_id, raw, footage)?;
    let video = record
        .mime
        .as_deref()
        .is_some_and(|m| m.starts_with("video/"));
    record.src.clone().filter(|_| video).map(|src| (src, false))
}

/// The longest a look waits for whisper to hear a clip for the first time.
const HEARD_WITHIN: std::time::Duration = std::time::Duration::from_secs(4);

/// `clip_sound_line`, without holding the pictures back: a clip still being heard is read on in
/// the background, and a later look has its words.
async fn sound_in_time(
    svc: &AgentService,
    doc: &Arc<Document>,
    brief: Option<&Value>,
    src: String,
) -> (Vec<kino_audio_plan::speech::ClipLine>, String) {
    let (svc, doc, brief) = (svc.clone(), Arc::clone(doc), brief.cloned());
    let work = crate::background::spawn(async move {
        Box::pin(clip_sound_line(&svc, &doc, brief.as_ref(), &src)).await
    });
    match tokio::time::timeout(crate::background::patience(HEARD_WITHIN), work).await {
        Ok(heard) => heard.unwrap_or_default(),
        Err(_) => (
            Vec::new(),
            "still being listened to; look again for its words".to_string(),
        ),
    }
}

/// What a video file says and how loud it is, as look source writes it (clipSoundLine): the
/// lines heard (the 3 first, read once with whisper in the clip's own language when it has sound
/// and no transcript yet) and the text, "" for a song or a silent file with no saved line.
async fn clip_sound_line(
    svc: &AgentService,
    doc: &Document,
    brief: Option<&Value>,
    src: &str,
) -> (Vec<kino_audio_plan::speech::ClipLine>, String) {
    use kino_audio_plan::speech::{clip_lines, clip_lines_text, clip_sound_text, read_clip_sound};
    let Some(id) = kino_store::parse_media_source(src)
        .map(|source| source.id)
        .filter(|id| kino_store::is_valid_media_id(id))
    else {
        return (Vec::new(), String::new());
    };
    let file = svc.media().media_path(&id);
    if !file.is_file() || crate::timeline_ops::music_beats(&file).is_some() {
        return (Vec::new(), String::new());
    }
    let level = file.clone();
    let lufs = tokio::task::spawn_blocking(move || crate::ref_heard::file_lufs(&level))
        .await
        .ok()
        .flatten();
    // A transcript heard before the brief's names changed still says what the clip says.
    let saved = crate::transcripts::saved(&file, doc, brief, src, true);
    // savedLinesOf with make: a clip with sound and no language check is heard in its own
    // language once (offline, never fetching the model).
    let said = match saved.clone() {
        Some(saved) if saved.language.is_some() => saved,
        _ if lufs.is_none() => saved.unwrap_or_default(),
        saved => {
            let english = match saved {
                Some(saved) => Ok(saved),
                None => crate::transcripts::get(&file, doc, brief, src).await,
            };
            match english {
                Ok(english) if crate::inspire::is_offline(svc) => {
                    crate::transcripts::hear_in_own_language(&file, &[], english).await
                }
                Ok(english) => {
                    Box::pin(crate::transcripts::heard(&file, doc, brief, src, english)).await
                }
                Err(_) => Default::default(),
            }
        }
    };
    let transcript = said;
    let said = clip_lines(&transcript, 3);
    let Some(lufs) = lufs else {
        let text = clip_lines_text(&said, 3);
        return (said, text);
    };
    // clipSoundOf: the level, the voice whisper heard but could not read, and other sounds.
    let summary = read_clip_sound(&transcript);
    let sounds = crate::clip_sounds::clip_sounds(
        &file,
        svc.config().repo_root.clone(),
        kino_audio_plan::speech::SOUND_SURE,
    )
    .await
    .ok();
    let summary = kino_audio_plan::speech::ClipSoundSummary {
        lines: said.clone(),
        ..summary
    };
    let text = clip_sound_text(Some(lufs), &summary, sounds.as_ref(), 3);
    (said, text)
}

/// The most lines heard look source of every clip names (the original's `heardShown`).
const HEARD_SHOWN: usize = 4;

/// A found clip's shot code (`F1.3`, or `F1` without a shot number), from its record's `footage`
/// and the project's found videos (`footage` in agent state); `None` for user-owned clips.
pub(crate) fn found_clip_label(
    record: &kino_store::MediaRecord,
    footage: Option<&Value>,
) -> Option<String> {
    let extra = record.extra.get("footage").filter(|f| f.is_object())?;
    // JS `String(value)` for a string or a number; `??` skips only null and missing.
    let text = |value: &Value| match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    };
    let said = ["code", "candidate", "id"]
        .iter()
        .find_map(|key| {
            extra
                .get(*key)
                .filter(|v| !v.is_null())
                .map(|v| text(v).unwrap_or_default())
        })
        .unwrap_or_default()
        .trim()
        .to_string();
    let candidate = extra
        .get("candidate")
        .and_then(&text)
        .filter(|c| !c.is_empty());
    let list: &[Value] = footage
        .and_then(|f| f["candidates"].as_array())
        .map_or(&[], Vec::as_slice);
    let code_of = |each: &Value| each["code"].as_str().map(str::to_string);
    let id_of = |each: &Value| each["id"].as_str().map(str::to_string);
    // The video's id first: a clip another project cut keeps that project's code, which may name
    // another video here (found-shared).
    let clash = candidate.as_ref().is_some_and(|c| {
        list.iter().any(|each| {
            code_of(each).as_deref() == Some(said.as_str()) && id_of(each).as_ref() != Some(c)
        })
    });
    let entry = candidate
        .as_ref()
        .and_then(|c| list.iter().find(|each| id_of(each).as_ref() == Some(c)))
        .or_else(|| {
            (!said.is_empty() && !clash)
                .then(|| {
                    list.iter().find(|each| {
                        code_of(each).as_deref() == Some(said.as_str())
                            || id_of(each).as_deref() == Some(said.as_str())
                    })
                })
                .flatten()
        });
    let found_code = |code: &str| {
        code.strip_prefix('F')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    let group = match entry.and_then(code_of) {
        Some(code) => code,
        None if clash => {
            let candidate = candidate.unwrap_or_default();
            candidate
                .strip_prefix("clip:")
                .unwrap_or(&candidate)
                .to_string()
        }
        None if found_code(&said) => said.clone(),
        None => match said.strip_prefix("clip:").unwrap_or(&said) {
            "" => "found".to_string(),
            rest => rest.to_string(),
        },
    };
    let shot = match &extra["shot"] {
        Value::Number(number) => number.as_f64(),
        Value::String(text) if !text.trim().is_empty() => text.trim().parse::<f64>().ok(),
        Value::Bool(flag) => Some(f64::from(u8::from(*flag))),
        _ => None,
    }
    .filter(|n| n.is_finite());
    Some(match shot {
        Some(n) if n.fract() == 0.0 => format!("{group}.{}", n as i64),
        Some(n) => format!("{group}.{n}"),
        None => group,
    })
}

/// look source of every clip: each video's shortest saved line (savedLinesOf, most 1, nothing
/// heard anew; songs and missing files say nothing), the 4 shortest first, and their line.
fn every_clip_heard(
    svc: &AgentService,
    doc: &Document,
    brief: Option<&Value>,
    records: &[kino_store::MediaRecord],
    project_id: &str,
    footage: Option<&Value>,
) -> (Vec<Value>, Option<String>) {
    let used: std::collections::HashSet<&str> = doc
        .scenes
        .iter()
        .flat_map(|scene| &scene.layers)
        .filter(|l| {
            matches!(
                l.layer_type,
                kino_schema::LayerType::Video | kino_schema::LayerType::Image
            )
        })
        .map(|l| l.src.as_str())
        .collect();
    let mut heard: Vec<(String, kino_audio_plan::speech::ClipLine)> = Vec::new();
    for record in records {
        let Some(src) = record.src.as_deref() else {
            continue;
        };
        let duration = record.extra.get("duration").and_then(Value::as_f64);
        let video = record
            .mime
            .as_deref()
            .is_some_and(|mime| mime.starts_with("video/"))
            && duration.is_some_and(|d| d > 0.0);
        if !video || !(kino_store::media_allowed_in(record, project_id) || used.contains(src)) {
            continue;
        }
        let Some(id) = kino_store::parse_media_source(src)
            .map(|source| source.id)
            .filter(|id| kino_store::is_valid_media_id(id))
        else {
            continue;
        };
        let file = svc.media().media_path(&id);
        if !file.is_file() || crate::timeline_ops::music_beats(&file).is_some() {
            continue;
        }
        let Some(saved) = crate::transcripts::saved(&file, doc, brief, src, true) else {
            continue;
        };
        // A found clip by its shot code, else by its file name (`clip.tag?.label ?? clip.name`).
        let name = found_clip_label(record, footage)
            .or_else(|| record.name.clone())
            .unwrap_or_else(|| record.id.clone());
        for line in kino_audio_plan::speech::clip_lines(&saved, 1) {
            heard.push((name.clone(), line));
        }
    }
    // In the sheet's order (by name), then shortest first.
    heard.sort_by_key(|(name, _)| name.to_lowercase());
    heard.sort_by(|(_, a), (_, b)| (a.end - a.start).total_cmp(&(b.end - b.start)));
    heard.truncate(HEARD_SHOWN);
    if heard.is_empty() {
        return (Vec::new(), None);
    }
    let words: Vec<String> = heard
        .iter()
        .map(|(clip, line)| {
            format!(
                "{clip} \"{}\" {:.1}-{:.1} s",
                line.text.replace('"', "'"),
                line.start,
                line.end
            )
        })
        .collect();
    let data = heard
        .iter()
        .map(|(clip, line)| {
            let mut one = json!({ "clip": clip });
            if let (Some(one), Value::Object(line)) = (one.as_object_mut(), json!(line)) {
                one.extend(line);
            }
            one
        })
        .collect();
    (
        data,
        Some(format!("heard (shortest first): {}", words.join(" · "))),
    )
}

/// Adds the clip's `sound:` line (with " (muted here)" on a layer at volume 0) before the
/// answer's last "Exact frames" line, else at its end, and the lines heard as `heard`.
fn with_clip_sound(
    answer: &mut ToolResponse,
    said: &[kino_audio_plan::speech::ClipLine],
    text: &str,
    muted: bool,
) {
    if !text.is_empty() {
        let line = format!(
            "sound: {text} (file s){}",
            if muted { " (muted here)" } else { "" }
        );
        let mut lines: Vec<String> = answer.text.lines().map(str::to_string).collect();
        match lines.iter().rposition(|l| l.starts_with("Exact frames:")) {
            Some(at) => lines.insert(at, line),
            None => lines.push(line),
        }
        answer.text = lines.join("\n");
    }
    if !said.is_empty()
        && let Some(data) = answer.data.as_object_mut()
    {
        data.insert("heard".to_string(), json!(said));
    }
}

/// `look {mode:"motion", scene?, from?, to?}` (`motionLook`): how the scene moves, from the
/// quality model at its sample rate and what its programs draw: a graph and a text trace, one line a 0.5 s
/// step, with cuts, beats, cues and check findings marked.
#[allow(clippy::too_many_arguments)]
fn mode_motion(
    svc: &AgentService,
    project_id: &str,
    rev: u64,
    doc: &Document,
    scene: &Scene,
    codes: &AgentCodes,
    state: &AgentState,
    input: &Value,
    drawn: kino_quality::DrawnPace,
) -> Result<ToolResponse, AgentError> {
    let (from, to) = crate::review::stretch(input, scene)?.unwrap_or((0.0, scene.duration));
    let media = StageMedia::new(svc.media());
    let mut fonts = kino_text::FontRegistry::with_bundled();
    media.register_fonts(&mut fonts, doc);
    let facts = crate::check_facts::gather(svc, project_id, doc, state, Some(&fonts));
    let report = svc.cached_data_check(project_id, rev, doc, scene, None, &facts)?;
    let options = kino_quality::check_view::CheckViewOptions {
        fonts: Some(&fonts),
        fps: None,
        reuse: true,
    };
    let view =
        kino_quality::check_view::create_check_view(doc, &scene.id, &options).map_err(|e| {
            AgentError::Internal(format!("the motion trace could not read the scene: {e}"))
        })?;
    let scene_ref = crate::refs::ref_name(&scene.id, codes);
    let (text, trace, marks, camera) = crate::motion_trace::motion_look(
        &view,
        doc,
        &scene_ref,
        (from, to),
        &report.findings,
        codes,
        drawn,
    );
    let img = crate::motion_trace::motion_graph_image(&trace, &marks, &camera)?;
    let path = cache_picture(&svc.config().data_dir, project_id, "motion", rev, &img)?;
    let text = format!("{text}\nimage {}", path.display());
    Ok(ToolResponse::ok(
        json!({ "rev": rev, "mode": "motion", "path": path }),
        text,
    ))
}

/// Put the saved pictures in the answer, so an agent sees them without reading a file.
/// `inline: false` (the `kino` command) says where they are instead.
pub(crate) fn attach_pictures(answer: &mut ToolResponse, input: &Value) -> Result<(), AgentError> {
    let inline = input.get("inline").and_then(Value::as_bool) != Some(false);
    let saved = match answer.data.get("pages").and_then(Value::as_array) {
        Some(pages) => pages.clone(),
        None => answer.data.get("path").cloned().into_iter().collect(),
    };
    let mut images = Vec::with_capacity(saved.len());
    for path in saved.iter().filter_map(Value::as_str) {
        let mut image = json!({ "path": path, "mime": "image/jpeg" });
        if inline {
            let data = base64::engine::general_purpose::STANDARD.encode(fs::read(path)?);
            image["data"] = Value::String(data);
        } else if !answer.text.contains(path) {
            answer.text.push_str(&format!("\nimage {path}"));
        }
        images.push(image);
    }
    if !images.is_empty() {
        answer.data["images"] = Value::Array(images);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_visual_look(
    media: &StageMedia,
    data_dir: &Path,
    project_id: &str,
    rev: u64,
    doc: &Document,
    scene: &Scene,
    mode: &str,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let dur = scene.duration.max(0.1);
    let at = input
        .get("t")
        .or_else(|| input.get("at"))
        .or_else(|| input.get("time"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        .clamp(0.0, dur);

    match mode {
        "grid" => {
            let (frames, _, _) = render_times(media, doc, scene, &[at], ZOOM_EDGE, false)?;
            let frame = &frames[0];
            let whole = CropRect {
                x: 0,
                y: 0,
                width: frame.width,
                height: frame.height,
            };
            let cells = |key| input.get(key).and_then(Value::as_u64).unwrap_or(6) as usize;
            let grid = ZoomGridSpec {
                columns: cells("columns"),
                rows: cells("rows"),
            };
            let img = compose_zoom(frame, whole, ZOOM_EDGE, Some(grid))?;
            let path = cache_picture(data_dir, project_id, mode, rev, &img)?;
            Ok(ToolResponse::ok(
                json!({
                    "mode": mode,
                    "at": at,
                    "path": path,
                    "width": img.width,
                    "height": img.height,
                }),
                format!("grid at {at:.2}s ({}x{})", img.width, img.height),
            ))
        }
        "filmstrip" => {
            let number = |key| input.get(key).and_then(Value::as_f64);
            let count = input.get("count").and_then(Value::as_u64).unwrap_or(8);
            let from = number("from").unwrap_or(0.0).clamp(0.0, dur);
            let to = number("to").unwrap_or(dur).clamp(from, dur);
            let times = even_times(from, to, count.clamp(2, 16) as usize);
            let (frames, w, h) = render_times(media, doc, scene, &times, TILE_LONG_EDGE, false)?;
            let tiles: Vec<LookTile> = frames
                .into_iter()
                .zip(&times)
                .map(|(frame, t)| LookTile {
                    frame,
                    label: format!("{t:.2}s"),
                    crop: None,
                })
                .collect();
            let img = compose_strip(&tiles, w, h)?;
            let path = cache_picture(data_dir, project_id, mode, rev, &img)?;
            Ok(ToolResponse::ok(
                json!({
                    "mode": mode,
                    "times": times,
                    "path": path,
                    "width": img.width,
                    "height": img.height,
                }),
                format!("filmstrip: {} frames, {from:.2}-{to:.2}s", times.len()),
            ))
        }
        "safe" => {
            let (frames, _, _) = render_times(media, doc, scene, &[at], 720, false)?;
            let frame = &frames[0];
            let mut canvas = LookCanvas::dark(frame.width, frame.height)?;
            canvas.draw_rgba(frame, None, 0, 0, frame.width, frame.height)?;
            let area = safe_area(f64::from(frame.width), f64::from(frame.height));
            // Action-safe 95% box (cyan) and title/social safe box (yellow).
            let ax = frame.width as f32 * 0.025;
            let ay = frame.height as f32 * 0.025;
            canvas.stroke_rect(
                ax,
                ay,
                frame.width as f32 * 0.95,
                frame.height as f32 * 0.95,
                2.0,
                [0x2e, 0xc4, 0xb6, 0xff],
            );
            canvas.stroke_rect(
                area.x as f32,
                area.y as f32,
                area.width as f32,
                area.height as f32,
                2.0,
                [0xff, 0xd2, 0x3f, 0xff],
            );
            let img = canvas.into_rgba();
            let path = cache_picture(data_dir, project_id, "safe", rev, &img)?;
            Ok(ToolResponse::ok(
                json!({
                    "mode": "safe",
                    "at": at,
                    "safeRect": { "x": area.x, "y": area.y, "width": area.width, "height": area.height },
                    "path": path,
                }),
                format!(
                    "Safe-area overlay at {:.2}s saved to {}",
                    at,
                    path.display()
                ),
            ))
        }
        "alpha" => {
            let (frames, _, _) = render_times(media, doc, scene, &[at], 720, true)?;
            let src = &frames[0];
            let mut out = vec![0u8; src.data.len()];
            let mut opaque_px = 0usize;
            for (in_px, out_px) in src
                .data
                .as_chunks::<4>()
                .0
                .iter()
                .zip(out.as_chunks_mut::<4>().0.iter_mut())
            {
                let a = in_px[3];
                if a > 0 {
                    opaque_px += 1;
                }
                *out_px = [a, a, a, 255];
            }
            let alpha_img = RgbaFrameBuffer::new(src.width, src.height, out)?;
            let path = cache_picture(data_dir, project_id, "alpha", rev, &alpha_img)?;
            let total = (src.width as usize * src.height as usize).max(1);
            let coverage = (opaque_px as f64 / total as f64) * 100.0;
            Ok(ToolResponse::ok(
                json!({
                    "mode": "alpha",
                    "at": at,
                    "opaquePercent": (coverage * 100.0).round() / 100.0,
                    "path": path,
                }),
                format!(
                    "Alpha matte at {:.2}s ({:.1}% non-transparent) saved to {}",
                    at,
                    coverage,
                    path.display()
                ),
            ))
        }
        "bounds" => {
            let (frames, _, _) = render_times(media, doc, scene, &[at], 720, false)?;
            let frame = &frames[0];
            let sx = frame.width as f32 / scene.width.max(1.0) as f32;
            let sy = frame.height as f32 / scene.height.max(1.0) as f32;
            let evaluated = evaluate_scene(scene, at).unwrap_or_else(|_| scene.clone());
            let mut canvas = LookCanvas::dark(frame.width, frame.height)?;
            canvas.draw_rgba(frame, None, 0, 0, frame.width, frame.height)?;
            let mut boxes = Vec::new();
            for (idx, layer) in evaluated.layers.iter().enumerate() {
                if !layer.visible || layer.opacity <= 0.01 {
                    continue;
                }
                let x = (layer.x as f32) * sx;
                let y = (layer.y as f32) * sy;
                let w = (layer.width as f32 * layer.scale_x as f32).abs() * sx;
                let h = (layer.height as f32 * layer.scale_y as f32).abs() * sy;
                canvas.stroke_rect(x, y, w.max(2.0), h.max(2.0), 1.5, [0xff, 0xd2, 0x3f, 0xff]);
                let tag = format!("L{}", idx + 1);
                canvas.draw_text(
                    &tag,
                    x.max(2.0) as i32 + 2,
                    y.max(2.0) as i32 + 2,
                    1,
                    [0xff, 0xd2, 0x3f, 0xff],
                );
                boxes.push(json!({
                    "id": layer.id,
                    "name": layer.name,
                    "x": layer.x,
                    "y": layer.y,
                    "width": layer.width,
                    "height": layer.height,
                }));
            }
            let img = canvas.into_rgba();
            let path = cache_picture(data_dir, project_id, "bounds", rev, &img)?;
            Ok(ToolResponse::ok(
                json!({
                    "mode": "bounds",
                    "at": at,
                    "boxes": boxes,
                    "path": path,
                }),
                format!(
                    "Layer bounds ({} visible) at {:.2}s saved to {}",
                    boxes.len(),
                    at,
                    path.display()
                ),
            ))
        }
        "palette" => {
            let (frames, _, _) = render_times(media, doc, scene, &[at], 320, false)?;
            let swatches = extract_palette(&frames[0], 6);
            let sw_w = 96u32;
            let sw_h = 84u32;
            let total_w = (swatches.len().max(1) as u32) * sw_w;
            let mut canvas = LookCanvas::dark(total_w, sw_h)?;
            for (i, (hex, rgb, share)) in swatches.iter().enumerate() {
                let x = i as u32 * sw_w;
                canvas.fill_rect(
                    x as f32,
                    0.0,
                    sw_w as f32,
                    56.0,
                    [rgb[0], rgb[1], rgb[2], 255],
                );
                canvas.draw_text(hex, x as i32 + 6, 60, 1, [0xff, 0xff, 0xff, 0xff]);
                canvas.draw_text(
                    &format!("{:.0}%", share * 100.0),
                    x as i32 + 6,
                    72,
                    1,
                    [0xb8, 0xbc, 0xc4, 0xff],
                );
            }
            let img = canvas.into_rgba();
            let path = cache_picture(data_dir, project_id, "palette", rev, &img)?;
            let colors: Vec<Value> = swatches
                .iter()
                .map(|(hex, _, share)| json!({ "hex": hex, "share": (share * 1000.0).round() / 1000.0 }))
                .collect();
            Ok(ToolResponse::ok(
                json!({
                    "mode": "palette",
                    "at": at,
                    "colors": colors,
                    "path": path,
                }),
                format!(
                    "Extracted {} palette color(s) at {:.2}s -> {}",
                    colors.len(),
                    at,
                    path.display()
                ),
            ))
        }
        "shots" => {
            let sample_n = input
                .get("count")
                .and_then(Value::as_u64)
                .map(|c| c as usize)
                .unwrap_or(16)
                .clamp(4, 32);
            let times = even_times(0.0, dur, sample_n);
            let (frames, w, h) = render_times(media, doc, scene, &times, 160, false)?;
            let mut det = StreamingShotDetector::new(sample_n);
            for (frame, &t) in frames.iter().zip(times.iter()) {
                let _ = det.push_rgba_frame(t, &frame.data, frame.width, frame.height);
            }
            let result = det.finish(ShotDetectionOptions {
                duration: Some(dur),
                ..ShotDetectionOptions::default()
            })?;
            let mut tiles: Vec<LookTile> = result
                .shots
                .iter()
                .take(8)
                .enumerate()
                .map(|(idx, s)| {
                    let mid = (s.start + s.end) * 0.5;
                    let nearest = times
                        .iter()
                        .enumerate()
                        .min_by(|(_, a), (_, b)| ((*a - mid).abs()).total_cmp(&((*b - mid).abs())))
                        .map(|(i, _)| i)
                        .unwrap_or(0);
                    LookTile {
                        frame: frames[nearest].clone(),
                        label: format!("S{} {:.1}-{:.1}s", idx + 1, s.start, s.end),
                        crop: None,
                    }
                })
                .collect();
            if tiles.is_empty() && !frames.is_empty() {
                tiles.push(LookTile {
                    frame: frames[0].clone(),
                    label: "S1 0.0s".to_string(),
                    crop: None,
                });
            }
            let sheet = compose_sheet(&tiles, 4, w, h)?;
            let path = cache_picture(data_dir, project_id, "shots", rev, &sheet)?;
            Ok(ToolResponse::ok(
                json!({
                    "mode": "shots",
                    "shotCount": result.shots.len(),
                    "shots": result.shots,
                    "path": path,
                }),
                format!(
                    "Detected {} shot(s); overview saved to {}",
                    result.shots.len(),
                    path.display()
                ),
            ))
        }
        "poster" => {
            let times = middle_times(dur, POSTER_SAMPLES);
            let (frames, _, _) = render_times(media, doc, scene, &times, 320, false)?;
            let candidates: Vec<(f64, RgbaFrameBuffer)> =
                times.iter().copied().zip(frames).collect();
            let pruner = CachePruner::new(data_dir);
            let generator = PosterGenerator::new(pruner.posters_dir(), POSTER_CACHE_BYTES);
            let key = format!("{project_id}-{}-r{rev}", scene.id);
            let poster_path = generator.make_from_frames(&key, &candidates)?;
            Ok(ToolResponse::ok(
                json!({
                    "mode": "poster",
                    "path": poster_path,
                    "times": times,
                }),
                match &poster_path {
                    Some(p) => format!("Poster saved to {}", p.display()),
                    None => "Could not generate a poster frame.".to_string(),
                },
            ))
        }
        _ => Err(AgentError::InvalidInput(format!(
            "Unsupported look mode \"{mode}\"."
        ))),
    }
}

fn extract_palette(frame: &RgbaFrameBuffer, count: usize) -> Vec<(String, [u8; 3], f64)> {
    let mut buckets: HashMap<(u8, u8, u8), usize> = HashMap::new();
    let mut total = 0usize;
    for px in frame.data.as_chunks::<4>().0.iter() {
        if px[3] < 16 {
            continue;
        }
        // Quantize to 5-bit buckets (step 16) for stable dominant clusters.
        let r = (px[0] / 16) * 16 + 8;
        let g = (px[1] / 16) * 16 + 8;
        let b = (px[2] / 16) * 16 + 8;
        *buckets.entry((r, g, b)).or_insert(0) += 1;
        total += 1;
    }
    let denom = total.max(1) as f64;
    let mut sorted: Vec<((u8, u8, u8), usize)> = buckets.into_iter().collect();
    sorted.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    sorted
        .into_iter()
        .take(count)
        .map(|((r, g, b), n)| {
            (
                format!("#{r:02x}{g:02x}{b:02x}"),
                [r, g, b],
                n as f64 / denom,
            )
        })
        .collect()
}

async fn mode_proxy(
    svc: &AgentService,
    scene: &Scene,
    input: &Value,
    data_dir: &Path,
) -> Result<ToolResponse, AgentError> {
    let media_src = input
        .get("media")
        .or_else(|| input.get("src"))
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .or_else(|| {
            scene
                .layers
                .iter()
                .find(|l| l.layer_type == LayerType::Video && !l.src.is_empty())
                .map(|l| l.src.clone())
        });

    let Some(src) = media_src else {
        return Ok(ToolResponse::ok(
            json!({ "mode": "proxy", "proxy": null }),
            "No video layer found in scene to build a proxy for.".to_string(),
        ));
    };

    let Some(video_path) = resolve_media_file(svc, &src) else {
        return Err(AgentError::NotFound(format!(
            "Could not locate media file for \"{src}\"."
        )));
    };

    let pruner = CachePruner::new(data_dir);
    let cache_dir = pruner.check_proxy_dir();
    let video_clone = video_path.clone();
    let proxy = tokio::task::spawn_blocking(move || {
        let mut mgr = CheckProxyManager::new(cache_dir, CHECK_PROXY_LIMIT_BYTES);
        let cfg = FfmpegPipeConfig::default();
        mgr.make_proxy(&cfg, &video_clone)
    })
    .await
    .map_err(|e| AgentError::Internal(format!("proxy task failed: {e}")))??;

    Ok(ToolResponse::ok(
        json!({
            "mode": "proxy",
            "source": video_path,
            "proxy": proxy,
        }),
        match &proxy {
            Some(p) => format!("480px check proxy ready at {}", p.display()),
            None => "Source video is already small or ineligible for proxy generation.".to_string(),
        },
    ))
}

fn resolve_media_file(svc: &AgentService, src: &str) -> Option<PathBuf> {
    if let Some(parsed) = kino_store::parse_media_source(src) {
        let p = svc.media().media_path(&parsed.id);
        if p.is_file() {
            return Some(p);
        }
    }
    let direct = PathBuf::from(src);
    if direct.is_file() {
        return Some(direct);
    }
    None
}

#[cfg(test)]
mod call_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ServiceConfig;

    #[test]
    fn watch_cache_dir_lives_under_look_cache_for_pruning() {
        let root = std::env::temp_dir().join(format!("kino-watch-dir-{}", uuid::Uuid::new_v4()));
        let dir = watch_cache_dir(&root);
        let look_dir = CachePruner::new(&root).look_dir();
        assert_eq!(dir.parent(), Some(look_dir.as_path()));
        assert_eq!(dir.file_name().and_then(|s| s.to_str()), Some("watch"));
    }

    #[test]
    fn watch_video_path_hashes_distinct_punctuation_and_long_prefixes() {
        let root = Path::new("/tmp/kino-hash-test");
        let a = watch_video_path(root, "a/b", 1, "s1");
        let b = watch_video_path(root, "a:b", 1, "s1");
        assert_ne!(a, b);
        let long_prefix = "p".repeat(52);
        let c = watch_video_path(root, &format!("{long_prefix}-alpha"), 2, "s1");
        let d = watch_video_path(root, &format!("{long_prefix}-beta"), 2, "s1");
        assert_ne!(c, d);
    }

    #[test]
    fn a_one_scene_video_is_cut_where_its_footage_changes() {
        let clip = |src: &str, at: f64, end: f64, width: f64| {
            let mut layer = kino_schema::create_layer(LayerType::Video);
            (layer.src, layer.width, layer.height) = (src.into(), width, width * 0.5625);
            (layer.media_start, layer.media_duration) = (at, end - at);
            layer
        };
        let mut doc = kino_schema::create_document();
        doc.scenes[0].duration = 12.0;
        doc.scenes[0].layers = vec![
            clip("a.mp4", 0.0, 4.0, 1920.0),
            clip("b.mp4", 4.0, 9.0, 1920.0),
            // A small picture on top is no shot.
            clip("icon.mp4", 6.0, 7.0, 220.0),
        ];
        // The last 3 seconds are a title with no footage.
        assert_eq!(film_cuts(&doc), [4.0, 9.0]);
        doc.scenes.push(kino_schema::create_scene());
        assert!(film_cuts(&doc).is_empty(), "scenes name their own shots");
        let picture = std::path::Path::new("posters/list-v3-r2-film-m0.jpg");
        assert_eq!(
            list_poster_share(picture),
            Some(middle_times(1.0, POSTER_SAMPLES)[0])
        );
    }

    #[test]
    fn a_shot_picture_is_named_by_what_it_shows() {
        let mut doc = kino_schema::create_document();
        doc.scenes[0].duration = 4.0;
        let mut title = kino_schema::create_layer(LayerType::Text);
        title.text = "One".to_string();
        doc.scenes[0].layers.push(title);
        let key = |doc: &Document, at: f64| shot_picture_key(doc, 0, at).expect("a key");
        let first = key(&doc, 1.0);

        // A longer, renamed scene, a sound and an edit in another scene show the same picture.
        let mut same = doc.clone();
        same.name = "Renamed".to_string();
        same.scenes[0].name = "Opening".to_string();
        same.scenes[0].duration = 6.0;
        same.scenes[0].layers[0].name = "Headline".to_string();
        let sound = kino_schema::create_layer(LayerType::Audio);
        same.scenes[0].layers.push(sound);
        same.scenes
            .push(kino_schema::create_scene_with_id("second"));
        assert_eq!(key(&same, 1.0), first);
        assert_eq!(key(&same, 3.0), first, "nothing moves in this scene");

        // A change that can be seen gives another picture.
        let mut other = doc.clone();
        other.scenes[0].layers[0].text = "Two".to_string();
        assert_ne!(key(&other, 1.0), first);
        assert_eq!(shot_picture_key(&doc, 7, 1.0), None, "no such scene");
    }

    /// One picture that breaks ends its job only: the same thread does the next one.
    #[test]
    fn the_shot_picture_thread_outlives_a_broken_job() {
        let root = std::env::temp_dir().join(format!("kino-shot-painter-{}", uuid::Uuid::new_v4()));
        let library = MediaLibrary::open(root.join("media")).expect("library");
        let doc = Arc::new(kino_schema::create_document());
        let painter = ShotPicturePainter::start(&library);
        painter.paint(Arc::clone(&doc), || panic!("a broken picture"), |_, _| {});
        let key = shot_picture_key(&doc, 0, 0.0).expect("key");
        let mut asks = vec![ShotPictureAsk {
            shot_id: "s".into(),
            slot: 0,
            scene_index: 0,
            time_secs: 0.0,
            held_key: None,
        }];
        let (tell, told) = mpsc::channel();
        painter.clone().paint(
            doc,
            move || asks.pop(),
            move |_, answer| {
                let _ = tell.send(answer);
            },
        );
        let wait = Duration::from_secs(10);
        let answer = told.recv_timeout(wait).expect("the next job is done");
        assert!(matches!(answer, ShotPictureAnswer::Picture { key: made, .. } if made == key));
        assert!(kept_shot_picture(&library, &key).is_some(), "in the cache");
        let file = shot_picture_file(&library, &key).expect("a file");
        fs::write(&file, b"damaged").expect("write");
        assert!(kept_shot_picture(&library, &key).is_none());
        assert!(
            !file.is_file(),
            "a damaged picture makes room for a new one"
        );
        drop(painter);
        assert_eq!(
            told.recv_timeout(wait),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn look_video_renders_and_reuses_cached_mp4_and_review_skips_pngs() {
        let dir = std::env::temp_dir().join(format!("kino-look-video-{}", uuid::Uuid::new_v4()));
        let svc = AgentService::open(ServiceConfig::new(&dir)).expect("open service");
        let created = svc
            .call(
                crate::ToolVerb::Project,
                json!({
                    "action": "create",
                    "id": "p-watch",
                    "name": "Watch Test",
                    "width": 640,
                    "height": 360,
                    "duration": 0.4,
                    "fps": 15
                }),
                CallerContext::for_channel("test"),
            )
            .await
            .expect("create project");
        assert!(created.ok, "{}", created.text);

        let edit = svc
            .call(
                crate::ToolVerb::Edit,
                json!({
                    "project": "p-watch",
                    "ops": [{
                        "op": "add_layer",
                        "layer": {
                            "type": "text",
                            "name": "Title",
                            "text": "Watch",
                            "x": 120,
                            "y": 140,
                            "width": 400,
                            "height": 80,
                            "fontSize": 48,
                            "fill": "#ffffff"
                        }
                    }]
                }),
                CallerContext::for_channel("test"),
            )
            .await
            .expect("add text");
        assert!(edit.ok, "{}", edit.text);

        let first = handle_look(
            &svc,
            &json!({ "project": "p-watch", "mode": "video" }),
            &CallerContext::default(),
        )
        .await
        .expect("first look video");
        assert!(first.ok, "{}", first.text);
        assert_eq!(first.data["cached"], false);
        let path_str = first.data["watchVideo"]["path"].as_str().expect("path");
        let video_path = PathBuf::from(path_str);
        assert!(video_path.is_file());
        assert!(video_path.starts_with(watch_cache_dir(&dir)));
        let mtime1 = fs::metadata(&video_path).unwrap().modified().unwrap();
        assert!(first.data["watchVideo"]["sizeBytes"].as_u64().unwrap_or(0) > 0);
        assert_eq!(first.data["watchVideo"]["width"], 640);
        assert_eq!(first.data["watchVideo"]["height"], 360);
        assert_eq!(first.data["watchVideo"]["hasAudio"], false);

        // Second call reuses the cached MP4 without re-encoding.
        let second = handle_look(
            &svc,
            &json!({ "project": "p-watch", "mode": "video" }),
            &CallerContext::default(),
        )
        .await
        .expect("second look video");
        assert!(second.ok, "{}", second.text);
        assert_eq!(second.data["cached"], true);
        let mtime2 = fs::metadata(&video_path).unwrap().modified().unwrap();
        assert_eq!(mtime1, mtime2);

        // Native video caller on look review attaches watchVideo and skips PNG contact sheets.
        let video_caller = CallerContext {
            watches_video: true,
            ..Default::default()
        };
        let review = handle_look(
            &svc,
            &json!({ "project": "p-watch", "mode": "review" }),
            &video_caller,
        )
        .await
        .expect("review watch-only");
        assert!(review.ok, "{}", review.text);
        assert_eq!(review.data["pages"], json!([]));
        assert!(review.data.get("images").is_none());
        assert_eq!(review.data["watchVideo"]["path"], path_str);

        // Source mode on a scene with no source video does not silently return the scene MP4.
        let source_missing = handle_look(
            &svc,
            &json!({ "project": "p-watch", "mode": "source", "inline": false }),
            &video_caller,
        )
        .await;
        if let Ok(resp) = source_missing {
            assert!(resp.data.get("watchVideo").is_none(), "{}", resp.text);
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
