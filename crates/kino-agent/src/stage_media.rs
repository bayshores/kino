//! The pictures, clips and uploaded fonts a project plays, read from the media folder and handed
//! to the renderer. `look`, `render`, the server's frame route and the app's stage all draw
//! through one of these.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use kino_anim::{media_frame_state, media_interpolation_of};
use kino_audio::dsp::{AudioMixer, ExternalStemBuffers, MixerConfig, SceneMix};
use kino_audio::music::SceneMusic;
use kino_audio::{DecodedClipCache, StereoAudio};
use kino_ml::depth::{DepthBackend, DepthEstimator};
use kino_ml::stems::{SeparatedStems, StemBackend, StemSeparator, StereoStem, stem_cache_paths};
use kino_platform::optical_flow::interpolate_rgba_frame;
use kino_render_gpu::ffmpeg_pipe::{FfmpegPipeDecoder, PipeDecodeOptions, probe_media};
use kino_render_gpu::fit;
use kino_render_gpu::gif_codec::GifDecoder;
use kino_render_gpu::raster_cache::decode_image_to_rgba;
use kino_render_gpu::{
    ExternalDepthFrame, ExternalLayerSource, ExternalRgbaFrame, FfmpegPipeConfig, GpuCompositor,
    LineArtDrawing, MusicFrame, RenderError, ScriptFrameAsk,
};
use kino_schema::{Document, Layer, LayerType, MediaInterpolation, Scene};
use kino_store::{CachePruner, MediaLibrary, document_media_ids, parse_media_source};
use kino_text::{FontRegistrationMetadata, FontRegistry};
use lru::LruCache;
use sha2::{Digest, Sha256};

use crate::program_models::{KnownModel, baked_model, model_id};

/// Decoded pictures kept in memory, oldest use dropped first. Keyed by file, its size and
/// modified time, and the drawn size.
const PICTURE_CACHE_BYTES: usize = 192 * 1024 * 1024;
/// Open clip decoders. Each is one FFmpeg process that waits while nobody asks for a frame.
const MAX_OPEN_CLIPS: usize = 8;
/// A clip nobody asked for in this long gives its decoder back when another one opens.
const IDLE_CLIP: Duration = Duration::from_secs(5);
/// Decoded frames one clip keeps, so a held frame, a step back and reverse playback are cheap.
const CLIP_RING_BYTES: usize = 64 * 1024 * 1024;
/// Small decoded frames kept for every layer that shows the same file (oldest dropped first), so a
/// check that jumps around the film reads each moment of a clip once.
const SMALL_FRAMES_BYTES: usize = 192 * 1024 * 1024;
/// The largest of them: a picture for a check or a sheet, not for a preview or an export.
const SMALL_FRAME_BYTES: usize = 512 * 1024;
/// Clips drawn no larger than this are read at this long edge, or at a half or quarter of it, so
/// the small sizes a check and a sheet draw at share their frames.
const SMALL_LONG_EDGE: u32 = 320;
/// Reading this many seconds forward is faster than starting the decoder again.
const READ_AHEAD_SECONDS: f64 = 2.0;
/// Frame lookups accept 1 ms of drift, like the engine's playback clock.
const SAMPLE_TOLERANCE: f64 = 0.001;
/// Interpolated slow-mo frames kept in memory (oldest dropped first).
const FLOW_CACHE_BYTES: usize = 64 * 1024 * 1024;
/// Monocular depth maps kept in memory per stage (oldest dropped first).
const DEPTH_MEM_CACHE_ENTRIES: usize = 32;
/// Marks a measured depth map among the guessed ones in the same cache.
const MEASURED: u64 = 1 << 63;
/// Maximum working dimension for local monocular depth estimation before GPU bilinear sampling.
const MAX_DEPTH_WORK_DIM: u32 = 640;

/// A file as it was when it was read: a changed file is read again.
#[derive(Clone, PartialEq, Eq, Hash)]
struct FileStamp {
    id: String,
    size: u64,
    modified: Option<SystemTime>,
}

#[derive(PartialEq, Eq, Hash)]
struct PictureKey {
    file: FileStamp,
    /// The drawn size, or (0, 0) for the whole picture as stored.
    size: (u32, u32),
    frame: usize,
}

struct PictureCache {
    entries: LruCache<PictureKey, ExternalRgbaFrame>,
    bytes: usize,
}

impl PictureCache {
    fn put(&mut self, key: PictureKey, frame: &ExternalRgbaFrame) {
        self.bytes += frame.rgba.len();
        if let Some((_, old)) = self.entries.push(key, frame.clone()) {
            self.bytes -= old.rgba.len();
        }
        while self.bytes > PICTURE_CACHE_BYTES
            && let Some((_, old)) = self.entries.pop_lru()
        {
            self.bytes -= old.rgba.len();
        }
    }
}

#[derive(Clone)]
struct ClipFacts {
    size: (u32, u32),
    fps: f64,
    last_frame: usize,
    decoder: Option<&'static str>,
    see_through: bool,
}

struct OpenClip {
    layer_id: String,
    file: FileStamp,
    size: (u32, u32),
    decoder: FfmpegPipeDecoder,
    next_frame: usize,
    ring: VecDeque<(usize, Arc<Vec<u8>>)>,
    asked: usize,
    used: Instant,
}

#[derive(PartialEq, Eq, Hash)]
struct FlowFrameKey {
    file: FileStamp,
    frame_a: usize,
    frame_b: usize,
    frac_milli: u16,
    mode: MediaInterpolation,
    size: (u32, u32),
}

struct FlowCache {
    entries: LruCache<FlowFrameKey, ExternalRgbaFrame>,
    bytes: usize,
}

impl FlowCache {
    fn put(&mut self, key: FlowFrameKey, frame: &ExternalRgbaFrame) {
        self.bytes += frame.rgba.len();
        if let Some((_, old)) = self.entries.push(key, frame.clone()) {
            self.bytes -= old.rgba.len();
        }
        while self.bytes > FLOW_CACHE_BYTES
            && let Some((_, old)) = self.entries.pop_lru()
        {
            self.bytes -= old.rgba.len();
        }
    }
}

#[derive(Clone)]
struct DepthMediaTarget {
    layer: Layer,
}

#[derive(PartialEq, Eq, Hash)]
struct DepthCacheKey {
    file: FileStamp,
    frame_bucket: u64,
    size: (u32, u32),
}

type DecodedClipFrame = ((u32, u32), Arc<Vec<u8>>);

/// Frames of at most [`SMALL_FRAME_BYTES`], by file, size and number.
#[derive(Default)]
struct SmallFrames {
    kept: HashMap<Arc<SmallClip>, HashMap<usize, Arc<Vec<u8>>>>,
    order: VecDeque<(Arc<SmallClip>, usize)>,
    bytes: usize,
}

type SmallClip = (FileStamp, (u32, u32));

impl SmallFrames {
    fn get(&self, clip: &SmallClip, frame: usize) -> Option<Arc<Vec<u8>>> {
        self.kept.get(clip)?.get(&frame).cloned()
    }

    fn keep(&mut self, clip: SmallClip, frame: usize, rgba: &Arc<Vec<u8>>) {
        if rgba.len() > SMALL_FRAME_BYTES || self.get(&clip, frame).is_some() {
            return;
        }
        let known = self.kept.get_key_value(&clip).map(|(clip, _)| clip.clone());
        let clip = known.unwrap_or_else(|| Arc::new(clip));
        let frames = self.kept.entry(clip.clone()).or_default();
        frames.insert(frame, rgba.clone());
        self.order.push_back((clip, frame));
        self.bytes += rgba.len();
        while self.bytes > SMALL_FRAMES_BYTES {
            let Some((clip, frame)) = self.order.pop_front() else {
                break;
            };
            let Some(frames) = self.kept.get_mut(&clip) else {
                continue;
            };
            self.bytes -= frames.remove(&frame).map_or(0, |rgba| rgba.len());
            if frames.is_empty() {
                self.kept.remove(&clip);
            }
        }
    }
}

struct Opened {
    pictures: PictureCache,
    small: SmallFrames,
    flow_frames: FlowCache,
    gifs: LruCache<FileStamp, GifDecoder>,
    facts: HashMap<FileStamp, ClipFacts>,
    clips: Vec<OpenClip>,
    /// Decoders started and frames read from them.
    #[cfg(test)]
    decoded: (usize, usize),
    problems: BTreeSet<String>,
    /// Layer names by id, for what `problems` says.
    names: HashMap<String, String>,
    /// Per-layer video frame interpolation mode (`Nearest`, `Blend`, `Flow`), populated in `prepare`.
    interpolations: HashMap<String, MediaInterpolation>,
    /// Visual media layers available as depth sources for `Layer::depth_cut`, populated in `prepare`.
    depth_media: HashMap<String, DepthMediaTarget>,
    /// Default depth media layer id when `DepthCutSpec::media_layer_id` is `None`.
    default_depth_media: Option<String>,
    /// The measured depth of each media file (`depth {layer}`), opened once; emptied when the
    /// document changes (`prepare`).
    depth_clips: HashMap<FileStamp, Vec<Arc<crate::depth_file::DepthClip>>>,
    /// In-memory LRU cache of estimated/loaded monocular depth maps.
    depth_frames: LruCache<DepthCacheKey, ExternalDepthFrame>,
    /// Line art side files by src, read once (or `None`, its problem noted); emptied when the
    /// document changes (`prepare`) and past LINE_FILES.
    lines: HashMap<String, Option<Arc<crate::line_art::LineArtFile>>>,
    /// 3D models by src, with the number of the file they came from (program_models.rs).
    models: LruCache<String, (u64, Result<KnownModel, String>)>,
    /// Script layers' inputs, files and hidden stretches by id, read in `prepare`.
    scripts: HashMap<String, Arc<crate::script_frames::ScriptLayer>>,
}

/// What programs hear: nothing is measured until one asks.
#[derive(Default)]
struct Listening {
    /// The prepared document, kept only when one of its programs follows the music.
    doc: Option<Arc<Document>>,
    /// Scenes mixed so far, by id; emptied when the document changes (`prepare`).
    scenes: HashMap<String, Arc<SceneMusic>>,
}

/// Line art side files one stage keeps open.
const LINE_FILES: usize = 8;
/// 3D models one stage keeps, about 12 MB each.
const MODEL_FILES: usize = 8;

/// Reads a project's media for the renderer. Keep one for as long as the same frames are drawn:
/// it holds the decoded pictures and the open clips.
pub struct StageMedia {
    library: MediaLibrary,
    ffmpeg: FfmpegPipeConfig,
    opened: Mutex<Opened>,
    music: Mutex<Listening>,
    /// Lazily initialized only when a layer requests `depth_cut`, preserving O(1) cost otherwise.
    depth_estimator: Mutex<Option<DepthEstimator>>,
}

impl StageMedia {
    pub(crate) fn library(&self) -> &MediaLibrary {
        &self.library
    }

    pub fn new(library: &MediaLibrary) -> Self {
        let entries = |n| std::num::NonZeroUsize::new(n).expect("not zero");
        Self {
            library: library.clone(),
            ffmpeg: FfmpegPipeConfig::default(),
            opened: Mutex::new(Opened {
                pictures: PictureCache {
                    entries: LruCache::new(entries(256)),
                    bytes: 0,
                },
                small: SmallFrames::default(),
                flow_frames: FlowCache {
                    entries: LruCache::new(entries(32)),
                    bytes: 0,
                },
                gifs: LruCache::new(entries(8)),
                facts: HashMap::new(),
                clips: Vec::new(),
                #[cfg(test)]
                decoded: (0, 0),
                problems: BTreeSet::new(),
                names: HashMap::new(),
                interpolations: HashMap::new(),
                depth_media: HashMap::new(),
                default_depth_media: None,
                depth_clips: HashMap::new(),
                depth_frames: LruCache::new(entries(DEPTH_MEM_CACHE_ENTRIES)),
                lines: HashMap::new(),
                models: LruCache::new(entries(MODEL_FILES)),
                scripts: HashMap::new(),
            }),
            music: Mutex::default(),
            depth_estimator: Mutex::new(None),
        }
    }

    /// Sets the video frame interpolation mode for a single layer (useful when calling
    /// `video_frame` directly without a prior `prepare`).
    pub fn set_layer_interpolation(&self, layer_id: impl Into<String>, mode: MediaInterpolation) {
        let mut opened = self.opened();
        if mode == MediaInterpolation::Nearest {
            opened.interpolations.remove(&layer_id.into());
        } else {
            opened.interpolations.insert(layer_id.into(), mode);
        }
    }

    fn opened(&self) -> MutexGuard<'_, Opened> {
        self.opened.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn listening(&self) -> MutexGuard<'_, Listening> {
        self.music.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What could not be drawn so far, one plain sentence each.
    pub fn problems(&self) -> Vec<String> {
        self.opened().problems.iter().cloned().collect()
    }

    /// Starts the list of problems again, for a document that changed.
    pub fn forget_problems(&self) {
        self.opened().problems.clear();
    }

    /// Closes every open clip: the stage is hidden or stands still.
    pub fn close_clips(&self) {
        self.opened().clips.clear();
    }

    /// A renderer that knows the fonts and LUTs `doc` uses. Draw with `Some(self)` as its media source.
    pub fn compositor(&self, doc: &Document) -> Result<GpuCompositor, RenderError> {
        let mut compositor = GpuCompositor::new()?;
        self.prepare(&mut compositor, doc);
        Ok(compositor)
    }

    /// Adds the uploaded fonts and LUTs `doc` uses to a renderer that is kept between frames.
    pub fn prepare(&self, compositor: &mut GpuCompositor, doc: &Document) {
        self.register_fonts(compositor.fonts_mut(), doc);
        let listens = |scene| !kino_ops::programs_that_listen(scene).is_empty();
        *self.listening() = Listening {
            doc: (doc.scenes.iter().any(listens)).then(|| Arc::new(doc.clone())),
            scenes: HashMap::new(),
        };
        let mut opened = self.opened();
        opened.lines.clear();
        opened.names = doc
            .scenes
            .iter()
            .flat_map(|scene| &scene.layers)
            .map(|layer| (layer.id.clone(), layer.name.clone()))
            .collect();
        opened.interpolations = doc
            .scenes
            .iter()
            .flat_map(|scene| &scene.layers)
            .filter(|layer| layer.layer_type == LayerType::Video)
            .filter_map(|layer| {
                let mode = media_interpolation_of(layer);
                (mode != MediaInterpolation::Nearest).then(|| (layer.id.clone(), mode))
            })
            .collect();
        opened.depth_clips.clear();
        opened.depth_media.clear();
        opened.default_depth_media = None;
        for scene in &doc.scenes {
            let scene_has_depth_cut = scene.layers.iter().any(|l| l.depth_cut.is_some());
            for layer in &scene.layers {
                if matches!(layer.layer_type, LayerType::Video | LayerType::Image)
                    && !layer.src.is_empty()
                {
                    if opened.default_depth_media.is_none()
                        && layer.visible
                        && (scene_has_depth_cut || layer.layer_type == LayerType::Video)
                    {
                        opened.default_depth_media = Some(layer.id.clone());
                    }
                    opened.depth_media.insert(
                        layer.id.clone(),
                        DepthMediaTarget {
                            layer: layer.clone(),
                        },
                    );
                }
            }
        }
        if opened.default_depth_media.is_none() {
            opened.default_depth_media = opened.depth_media.keys().next().cloned();
        }
        opened.scripts = doc
            .scenes
            .iter()
            .flat_map(|scene| scene.layers.iter().map(move |layer| (scene, layer)))
            .filter(|(_, layer)| layer.layer_type == LayerType::Script)
            .map(|(scene, layer)| {
                let script = crate::script_frames::ScriptLayer::of(layer, scene, &self.library);
                (layer.id.clone(), Arc::new(script))
            })
            .collect();
        drop(opened);
        for id in document_media_ids(doc) {
            if !id.ends_with(".cube") {
                continue;
            }
            let src = format!("/api/media/{id}");
            let path = self.library.media_path(&id);
            if let Err(error) = compositor
                .lut_cache_mut()
                .register_cube_file(src.as_str(), &path)
            {
                self.note_problem(format!("{src} could not be read: {error}"));
            }
        }
    }

    /// Adds the uploaded fonts `doc` uses. Only the files it names are read, and a family with
    /// no file of its own is looked up by name in the library.
    pub fn register_fonts(&self, fonts: &mut FontRegistry, doc: &Document) {
        let mut sources = BTreeSet::new();
        let mut families = BTreeSet::new();
        for layer in doc.scenes.iter().flat_map(|s| &s.layers) {
            collect_fonts(layer, &mut sources, &mut families);
        }
        let catalog: BTreeSet<String> = sources
            .iter()
            .filter(|source| source.starts_with("/api/fonts/fs-"))
            .cloned()
            .collect();
        if let Some(data_dir) = self.library.media_root().parent() {
            crate::font_catalog::register_kept(fonts, data_dir, &BTreeSet::new(), &catalog);
            crate::glyph_fallback::register_kept(fonts, data_dir, doc);
        }
        for source in &sources {
            let Some(media) = parse_media_source(source) else {
                continue;
            };
            let name = self
                .library
                .read_record(&media.id)
                .ok()
                .flatten()
                .and_then(|record| record.name);
            self.register_font(fonts, &media.id, name.as_deref());
        }
        self.register_families(fonts, families);
    }

    /// Adds the uploaded files of `families`, looked up by name in the library, then the faces of
    /// kino's font catalog kept on this computer (`crate::font_catalog`).
    pub fn register_families(&self, fonts: &mut FontRegistry, mut families: BTreeSet<String>) {
        let known = |fonts: &FontRegistry, family: &str| {
            fonts.entries().iter().any(|entry| {
                std::iter::once(&entry.family)
                    .chain(&entry.aliases)
                    .any(|name| name.eq_ignore_ascii_case(family))
            })
        };
        families.retain(|family| !known(fonts, family));
        if families.is_empty() {
            return;
        }
        for record in self.library.read_all_records().unwrap_or_default() {
            if record
                .mime
                .as_deref()
                .is_some_and(|m| m.starts_with("font/"))
            {
                self.register_font(fonts, &record.id, record.name.as_deref());
            }
        }
        families.retain(|family| !known(fonts, family));
        if let Some(data_dir) = self.library.media_root().parent() {
            crate::font_catalog::register_kept(fonts, data_dir, &families, &BTreeSet::new());
        }
    }

    /// Adds every font file of the media library (the project's imported fonts) and answers
    /// their paths.
    pub(crate) fn register_library_fonts(&self, fonts: &mut FontRegistry) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        for record in self.library.read_all_records().unwrap_or_default() {
            if record
                .mime
                .as_deref()
                .is_some_and(|m| m.starts_with("font/"))
            {
                self.register_font(fonts, &record.id, record.name.as_deref());
                paths.push(self.library.media_path(&record.id));
            }
        }
        paths
    }

    fn register_font(&self, fonts: &mut FontRegistry, id: &str, file_name: Option<&str>) {
        let stem = file_name
            .and_then(|name| Path::new(name).file_stem())
            .map(|stem| stem.to_string_lossy().trim().to_string())
            .filter(|stem| !stem.is_empty());
        let metadata = |family: Option<String>| FontRegistrationMetadata {
            id: Some(id.to_string()),
            source: Some(format!("/api/media/{id}")),
            aliases: stem.iter().cloned().collect(),
            family,
            ..FontRegistrationMetadata::default()
        };
        let path = self.library.media_path(id);
        let added = fonts
            .register_file(&path, metadata(None))
            .or_else(|_| fonts.register_file(&path, metadata(stem.clone())));
        if let Err(error) = added {
            self.opened().problems.insert(format!(
                "The font {} could not be read: {error}",
                file_name.unwrap_or(id)
            ));
        }
    }

    fn file(&self, src: &str) -> Result<(FileStamp, PathBuf, Option<u32>), String> {
        let media = parse_media_source(src)
            .ok_or_else(|| format!("\"{src}\" is not a file in kino's media library"))?;
        let path = self.library.media_path(&media.id);
        let facts = std::fs::metadata(&path)
            .map_err(|_| format!("{src} is missing from kino's media library"))?;
        let stamp = FileStamp {
            id: media.id,
            size: facts.len(),
            modified: facts.modified().ok(),
        };
        Ok((stamp, path, media.frame))
    }

    fn picture(&self, src: &str, time: f64, size: (u32, u32)) -> Result<ExternalRgbaFrame, String> {
        let (file, path, fixed_frame) = self.file(src)?;
        let unreadable = |e: &dyn std::fmt::Display| format!("{src} could not be read: {e}");
        let mut opened = self.opened();
        let opened = &mut *opened;

        let is_gif = file.id.ends_with(".gif");
        let mut frame = 0;
        if is_gif {
            if !opened.gifs.contains(&file) {
                let gif = GifDecoder::from_file(&path).map_err(|e| unreadable(&e))?;
                opened.gifs.put(file.clone(), gif);
            }
            let gif = opened.gifs.get(&file).expect("just opened");
            frame = fixed_frame.map_or_else(|| gif.frame_index_at_time(time), |n| n as usize);
        }
        let key = |size| PictureKey {
            file: file.clone(),
            size,
            frame,
        };
        if let Some(done) = opened.pictures.entries.get(&key(size)) {
            return Ok(done.clone());
        }
        let mut fitted = if file.id.ends_with(".svg") {
            let markup = std::fs::read_to_string(&path).map_err(|e| unreadable(&e))?;
            fit::svg_cover(&markup, size.0, size.1).map_err(|e| unreadable(&e))?
        } else {
            let whole = if is_gif {
                let gif = opened.gifs.get_mut(&file).expect("opened above");
                let picture = gif.decode_frame(frame).map_err(|e| unreadable(&e))?;
                ExternalRgbaFrame {
                    width: picture.width,
                    height: picture.height,
                    rgba: Arc::new(picture.data.clone()),
                    premultiplied: false,
                    content_hash: 0,
                }
            } else if let Some(whole) = opened.pictures.entries.get(&key((0, 0))) {
                whole.clone()
            } else {
                let bytes = std::fs::read(&path).map_err(|e| unreadable(&e))?;
                let whole = decode_image_to_rgba(&bytes).map_err(|e| unreadable(&e))?;
                opened.pictures.put(key((0, 0)), &whole);
                whole
            };
            fit::cover(&whole, size.0, size.1).ok_or_else(|| unreadable(&"its size is wrong"))?
        };
        fitted.content_hash = hash_of(&(&file, size, frame));
        opened.pictures.put(key(size), &fitted);
        Ok(fitted)
    }

    fn clip_facts(
        &self,
        opened: &mut Opened,
        file: &FileStamp,
        path: &Path,
    ) -> Result<ClipFacts, RenderError> {
        if let Some(facts) = opened.facts.get(file) {
            return Ok(facts.clone());
        }
        let probe = probe_media(&self.ffmpeg, path)?;
        let (Some(width), Some(height)) = (probe.width, probe.height) else {
            return Err(RenderError::Render("it has no picture".to_string()));
        };
        let fps = probe.fps.unwrap_or(30.0).clamp(1.0, 60.0);
        let facts = ClipFacts {
            size: (width, height),
            fps,
            last_frame: probe.duration_secs.map_or(usize::MAX, |d| {
                ((d * fps).round() as usize).saturating_sub(1)
            }),
            decoder: probe.alpha_decoder(),
            see_through: probe.has_alpha,
        };
        if opened.facts.len() >= 512 {
            opened.facts.clear();
        }
        opened.facts.insert(file.clone(), facts.clone());
        Ok(facts)
    }

    #[allow(clippy::too_many_arguments)]
    fn decode_clip_frame_at(
        &self,
        opened: &mut Opened,
        layer_id: &str,
        file: &FileStamp,
        path: &Path,
        facts: &ClipFacts,
        need: (u32, u32),
        wanted: usize,
        time: f64,
        src: &str,
    ) -> Result<DecodedClipFrame, String> {
        let unreadable = |e: RenderError| format!("{src} could not be read: {e}");
        if let Some(rgba) = opened.small.get(&(file.clone(), need), wanted) {
            return Ok((need, rgba));
        }
        // Whichever layer it was started for: copies of a clip show the same frame, and a decoder
        // each would be more than may stay open, so all of them would start again on every frame.
        let fits = |clip: &OpenClip| clip.file == *file && big_enough(clip.size, need, facts.size);
        let ahead = (facts.fps * READ_AHEAD_SECONDS) as usize;
        // The decoder that has the frame, else the one with the fewest frames left to it.
        let left = |clip: &OpenClip| {
            if clip.ring.iter().any(|(n, _)| *n == wanted) {
                return Some(0);
            }
            let left = wanted.checked_sub(clip.next_frame)?;
            (left <= ahead).then_some(left + 1)
        };
        let ready = (0..opened.clips.len())
            .filter(|&i| fits(&opened.clips[i]))
            .filter_map(|i| Some((left(&opened.clips[i])?, i)))
            .min();
        let index = match ready.map(|(_, index)| index) {
            Some(index) => index,
            None => {
                // A short step back is reverse playback or scrubbing: start a little earlier, so
                // the frames before this one are already decoded.
                let room = ring_frames(need);
                let stepped_back = opened
                    .clips
                    .iter()
                    .filter(|c| c.layer_id == layer_id && fits(c))
                    .any(|c| wanted < c.asked && c.asked - wanted <= room);
                let start = wanted.saturating_sub(if stepped_back { room - 1 } else { 0 });
                // A program may read a clip at two moments, now and later: the decoder last used
                // stays beside the new one, or the two would start again on every frame.
                let last = opened
                    .clips
                    .iter()
                    .filter(|c| c.layer_id == layer_id && fits(c))
                    .map(|c| c.used)
                    .max();
                opened.clips.retain(|c| {
                    let stays = c.layer_id != layer_id || Some(c.used) == last;
                    stays && c.used.elapsed() < IDLE_CLIP
                });
                while opened.clips.len() >= MAX_OPEN_CLIPS {
                    let oldest = (0..opened.clips.len()).min_by_key(|&i| opened.clips[i].used);
                    opened.clips.swap_remove(oldest.expect("not empty"));
                }
                let options = PipeDecodeOptions {
                    width: Some(need.0),
                    height: Some(need.1),
                    start_secs: Some(start as f64 / facts.fps),
                    fps: Some(facts.fps),
                    on_grid: true,
                    decoder: facts.decoder.map(str::to_string),
                    ..PipeDecodeOptions::default()
                };
                let decoder =
                    FfmpegPipeDecoder::open(&self.ffmpeg, path, &options).map_err(unreadable)?;
                #[cfg(test)]
                {
                    opened.decoded.0 += 1;
                }
                opened.clips.push(OpenClip {
                    layer_id: layer_id.to_string(),
                    file: file.clone(),
                    size: need,
                    decoder,
                    next_frame: start,
                    ring: VecDeque::new(),
                    asked: wanted,
                    used: Instant::now(),
                });
                opened.clips.len() - 1
            }
        };
        let clip = &mut opened.clips[index];
        (clip.asked, clip.used) = (wanted, Instant::now());
        let room = ring_frames(clip.size);
        while clip.next_frame <= wanted {
            let Some(frame) = clip.decoder.read_next_frame().map_err(unreadable)? else {
                opened.clips.swap_remove(index);
                return Err(format!("{src} has no picture at {time:.2}s"));
            };
            if clip.ring.len() >= room {
                clip.ring.pop_front();
            }
            let rgba = Arc::new(frame.data);
            let known = (file.clone(), clip.size);
            opened.small.keep(known, clip.next_frame, &rgba);
            clip.ring.push_back((clip.next_frame, rgba));
            clip.next_frame += 1;
            #[cfg(test)]
            {
                opened.decoded.1 += 1;
            }
        }
        let rgba = clip.ring.iter().find(|(n, _)| *n == wanted);
        let Some((_, rgba)) = rgba else {
            return Err(format!("{src} has no picture at {time:.2}s"));
        };
        Ok((clip.size, Arc::clone(rgba)))
    }

    fn clip_frame(
        &self,
        layer_id: &str,
        src: &str,
        time: f64,
        size: (u32, u32),
    ) -> Result<ExternalRgbaFrame, String> {
        let (file, path, _) = self.file(src)?;
        let unreadable = |e: RenderError| format!("{src} could not be read: {e}");
        let mut opened = self.opened();
        let mode = opened
            .interpolations
            .get(layer_id)
            .copied()
            .unwrap_or(MediaInterpolation::Nearest);
        let facts = self
            .clip_facts(&mut opened, &file, &path)
            .map_err(unreadable)?;
        let need = read_size(facts.size, size);

        if matches!(mode, MediaInterpolation::Blend | MediaInterpolation::Flow) {
            let exact = (time.max(0.0) * facts.fps).clamp(0.0, facts.last_frame as f64);
            let idx_a = (exact.floor() as usize).min(facts.last_frame);
            let idx_b = (idx_a + 1).min(facts.last_frame);
            let frac = (exact - idx_a as f64).clamp(0.0, 1.0) as f32;
            if idx_a != idx_b && frac > 1e-3 && frac < 1.0 - 1e-3 {
                let frac_milli = (frac * 1000.0).round() as u16;
                let flow_key = FlowFrameKey {
                    file: file.clone(),
                    frame_a: idx_a,
                    frame_b: idx_b,
                    frac_milli,
                    mode,
                    size,
                };
                if let Some(cached) = opened.flow_frames.entries.get(&flow_key) {
                    return Ok(cached.clone());
                }
                let (size_a, rgba_a) = self.decode_clip_frame_at(
                    &mut opened,
                    layer_id,
                    &file,
                    &path,
                    &facts,
                    need,
                    idx_a,
                    time,
                    src,
                )?;
                let (size_b, rgba_b) = self.decode_clip_frame_at(
                    &mut opened,
                    layer_id,
                    &file,
                    &path,
                    &facts,
                    need,
                    idx_b,
                    time,
                    src,
                )?;
                drop(opened);

                let interp_rgba = if size_a == size_b {
                    Arc::new(interpolate_rgba_frame(
                        &rgba_a, &rgba_b, size_a.0, size_a.1, frac, mode,
                    ))
                } else {
                    rgba_a
                };
                let frame = ExternalRgbaFrame {
                    width: size_a.0,
                    height: size_a.1,
                    rgba: interp_rgba,
                    premultiplied: !facts.see_through,
                    content_hash: 0,
                };
                let mut frame = fit::contain(frame, size.0, size.1);
                frame.content_hash = hash_of(&(
                    &file,
                    idx_a,
                    idx_b,
                    frac_milli,
                    mode,
                    frame.width,
                    frame.height,
                ));
                self.opened().flow_frames.put(flow_key, &frame);
                return Ok(frame);
            }
            let single = if frac >= 1.0 - 1e-3 { idx_b } else { idx_a };
            let (clip_size, rgba) = self.decode_clip_frame_at(
                &mut opened,
                layer_id,
                &file,
                &path,
                &facts,
                need,
                single,
                time,
                src,
            )?;
            let frame = ExternalRgbaFrame {
                width: clip_size.0,
                height: clip_size.1,
                rgba,
                premultiplied: !facts.see_through,
                content_hash: 0,
            };
            drop(opened);
            let mut frame = fit::contain(frame, size.0, size.1);
            frame.content_hash = hash_of(&(&file, single, frame.width, frame.height));
            return Ok(frame);
        }

        let wanted =
            (((time.max(0.0) + SAMPLE_TOLERANCE) * facts.fps) as usize).min(facts.last_frame);
        let (clip_size, rgba) = self.decode_clip_frame_at(
            &mut opened,
            layer_id,
            &file,
            &path,
            &facts,
            need,
            wanted,
            time,
            src,
        )?;
        let frame = ExternalRgbaFrame {
            width: clip_size.0,
            height: clip_size.1,
            rgba,
            premultiplied: !facts.see_through,
            content_hash: 0,
        };
        drop(opened);
        let mut frame = fit::contain(frame, size.0, size.1);
        frame.content_hash = hash_of(&(&file, wanted, frame.width, frame.height));
        Ok(frame)
    }

    /// The measured depth of a media layer's picture at scene second `time`, laid out as the layer
    /// shows it, or None when `depth` was not run on that part of the file.
    fn measured_depth(&self, layer: &Layer, time: f64) -> Option<ExternalDepthFrame> {
        let still = layer.layer_type == LayerType::Image;
        let source_time = if still {
            0.0
        } else {
            media_frame_state(layer, time).source_time.max(0.0)
        };
        let (file, path, _) = self.file(&layer.src).ok()?;
        let mut opened = self.opened();
        if !opened.depth_clips.contains_key(&file) {
            let kept = self
                .library
                .media_root()
                .parent()
                .map_or(Vec::new(), |dir| {
                    crate::depth_file::stretches(dir, &file.id, &path)
                });
            let clips = kept
                .iter()
                .filter_map(|(_, _, path)| crate::depth_file::DepthClip::open(path))
                .map(Arc::new)
                .collect();
            opened.depth_clips.insert(file.clone(), clips);
        }
        let (clip, index) = opened.depth_clips[&file]
            .iter()
            .find_map(|clip| Some((clip.clone(), clip.index_at(source_time)?)))?;
        let key = DepthCacheKey {
            frame_bucket: MEASURED | (clip.note.first + index as u64 * clip.note.step),
            size: (layer.width as u32, layer.height as u32),
            file,
        };
        if let Some(frame) = opened.depth_frames.get(&key) {
            return Some(frame.clone());
        }
        drop(opened);
        let frame = clip.fitted(index, (layer.width, layer.height), still)?;
        self.opened().depth_frames.put(key, frame.clone());
        Some(frame)
    }

    fn resolve_depth_frame(
        &self,
        media_layer_id: Option<&str>,
        time: f64,
    ) -> Result<ExternalDepthFrame, String> {
        let target = {
            let opened = self.opened();
            media_layer_id
                .and_then(|id| opened.depth_media.get(id))
                .or_else(|| {
                    opened
                        .default_depth_media
                        .as_deref()
                        .and_then(|id| opened.depth_media.get(id))
                })
                .cloned()
        }
        .ok_or_else(|| "no media layer available for depthCut".to_string())?;

        if let Some(frame) = self.measured_depth(&target.layer, time) {
            return Ok(frame);
        }
        let work_size = working_depth_size(target.layer.width, target.layer.height);
        let (file, _, fixed_frame) = self.file(&target.layer.src)?;
        let (frame_bucket, rgba_frame) = match target.layer.layer_type {
            LayerType::Image => {
                let frame = self.picture(&target.layer.src, time, work_size)?;
                let bucket = if file.id.ends_with(".gif") {
                    fixed_frame.map_or_else(|| (time.max(0.0) * 30.0).round() as u64, u64::from)
                } else {
                    0
                };
                (bucket, frame)
            }
            LayerType::Video => {
                let state = media_frame_state(&target.layer, time);
                let source_time = state.source_time.max(0.0);
                let frame =
                    self.clip_frame(&target.layer.id, &target.layer.src, source_time, work_size)?;
                let bucket = (source_time * 30.0).round() as u64;
                (bucket, frame)
            }
            _ => {
                return Err(format!(
                    "depthCut media layer \"{}\" is not an image or video",
                    target.layer.name
                ));
            }
        };

        let mem_key = DepthCacheKey {
            file: file.clone(),
            frame_bucket,
            size: (rgba_frame.width, rgba_frame.height),
        };
        if let Some(cached) = self.opened().depth_frames.get(&mem_key) {
            return Ok(cached.clone());
        }

        let straight = unpremultiply_if_needed(&rgba_frame);
        let data_dir = self.library.media_root().parent().map(Path::to_path_buf);
        let cache_key = sha256_cache_key(
            "depth",
            &file,
            frame_bucket,
            rgba_frame.width,
            rgba_frame.height,
        );

        let result = {
            let mut guard = self
                .depth_estimator
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let estimator = guard.get_or_insert_with(|| {
                let dir = data_dir.as_deref().unwrap_or_else(|| Path::new("."));
                DepthEstimator::new(dir)
            });
            if let Some(ref dir) = data_dir {
                estimator.estimate_or_load_rgba(
                    dir,
                    &cache_key,
                    &straight,
                    rgba_frame.width,
                    rgba_frame.height,
                )
            } else {
                estimator.estimate_rgba(&straight, rgba_frame.width, rgba_frame.height)
            }
        }
        .map_err(|e| format!("monocular depth estimation failed: {e}"))?;

        if result.backend != DepthBackend::DiskCache
            && let Some(ref dir) = data_dir
        {
            let _ = CachePruner::new(dir).prune_depth(None, None, now_epoch_ms());
        }

        let ext = ExternalDepthFrame {
            width: result.depth.width,
            height: result.depth.height,
            values: result.depth.values,
        };
        self.opened().depth_frames.put(mem_key, ext.clone());
        Ok(ext)
    }

    fn note_problem(&self, reason: String) {
        let mut opened = self.opened();
        if opened.problems.len() < 20 {
            opened.problems.insert(reason);
        }
    }

    /// Keeps the reason when a layer cannot be drawn, so the caller can say it.
    fn noted<T>(&self, layer_id: &str, made: Result<T, String>) -> Option<T> {
        let named = |reason| {
            let opened = self.opened();
            let name = opened.names.get(layer_id).map_or(layer_id, String::as_str);
            format!("\"{name}\": {reason}")
        };
        made.map_err(|reason| self.note_problem(named(reason))).ok()
    }
}

impl ExternalLayerSource for StageMedia {
    /// The drawing a traced line art layer shows at its clip's `source_time`: the side file is
    /// parsed once and kept, so a frame costs a lookup and a binary search.
    fn line_art(&self, src: &str, source_time: f64) -> Option<LineArtDrawing> {
        let file = {
            let mut opened = self.opened();
            match opened.lines.get(src) {
                Some(known) => known.clone(),
                None => {
                    let read = crate::line_art::read_line_art(&self.library.media_path(""), src);
                    let file = read.map_err(|problem| opened.problems.insert(problem)).ok();
                    if opened.lines.len() >= LINE_FILES {
                        opened.lines.clear();
                    }
                    opened.lines.insert(src.to_string(), file.clone());
                    file
                }
            }
        }?;
        let index = kino_blocks::line_trace::drawing_at(&file.times, source_time)?;
        let mut hasher = DefaultHasher::new();
        (src, index).hash(&mut hasher);
        Some(LineArtDrawing {
            d: file.paths.get(index)?.clone(),
            width: file.width,
            height: file.height,
            content_hash: hasher.finish(),
        })
    }

    /// A program's 3D model: read and baked once, then kept until its file changes.
    fn model(&self, src: &str) -> Result<KnownModel, String> {
        let (now, _) = model_id(&self.library, src)?;
        let known = self.opened().models.get(src).cloned();
        if let Some((then, model)) = known
            && then == now
        {
            return model;
        }
        let model = baked_model(&self.library, src);
        let entry = (now, model.clone());
        self.opened().models.put(src.to_string(), entry);
        model
    }

    fn video_frame(
        &self,
        layer_id: &str,
        src: &str,
        source_time: f64,
        width: u32,
        height: u32,
    ) -> Option<ExternalRgbaFrame> {
        if src.is_empty() {
            return None;
        }
        self.noted(
            layer_id,
            self.clip_frame(layer_id, src, source_time, (width, height)),
        )
    }

    fn image_frame(
        &self,
        layer_id: &str,
        src: &str,
        source_time: f64,
        width: u32,
        height: u32,
    ) -> Option<ExternalRgbaFrame> {
        if src.is_empty() {
            return None;
        }
        self.noted(layer_id, self.picture(src, source_time, (width, height)))
    }

    /// A script layer's picture at the frame's time, drawn by the shared script host and kept in
    /// its frame cache (script_frames.rs).
    fn script_frame(&self, ask: &ScriptFrameAsk<'_>) -> Option<ExternalRgbaFrame> {
        if ask.script.trim().is_empty() {
            return None;
        }
        let layer = self.opened().scripts.get(ask.layer_id).cloned();
        let layer = layer.unwrap_or_default();
        crate::script_frames::draw(&layer, ask)
            .map_err(|reason| {
                let name = self.opened().names.get(ask.layer_id).cloned();
                let name = name.unwrap_or_else(|| ask.layer_id.to_string());
                self.note_problem(format!("script layer \"{name}\": {reason}"));
            })
            .ok()
    }

    /// Monocular depth map (`0.0` = near, `1.0` = far) for a footage/image layer driving
    /// `Layer::depth_cut`, backed by local `DepthEstimator` + bounded `cache/depth` LRU cache.
    fn depth_frame(&self, media_layer_id: Option<&str>, time: f64) -> Option<ExternalDepthFrame> {
        self.resolve_depth_frame(media_layer_id, time).ok()
    }

    fn depth_map(&self, layer_id: &str, time: f64) -> Option<ExternalDepthFrame> {
        let layer = self.opened().depth_media.get(layer_id)?.layer.clone();
        self.measured_depth(&layer, time)
    }

    /// The scene's own mix, measured and placed once for each document.
    fn music(&self, scene_id: &str, time: f64) -> Option<MusicFrame> {
        let mut listening = self.listening();
        if !listening.scenes.contains_key(scene_id) {
            let doc = listening.doc.clone()?;
            let scene = doc.scenes.iter().find(|scene| scene.id == scene_id)?;
            let (music, problems) = crate::program_music::scene_music(&self.library, &doc, scene);
            for problem in problems {
                self.note_problem(problem);
            }
            (listening.scenes).insert(scene_id.to_string(), Arc::new(music));
        }
        let heard = listening.scenes.get(scene_id)?.at(time);
        Some(MusicFrame {
            bass: heard.bass,
            mids: heard.mids,
            treble: heard.treble,
            loud: heard.loud,
            hit: heard.hit,
            beat: heard.beat,
            bar: heard.bar,
            beats: heard.beats,
            bands: heard.bands,
        })
    }
}

/// What a scene sounds like with a caller-supplied mixer configuration (e.g. `-1.6 dBTP` headroom
/// for lossy AAC export).
///
/// When any visible audio/video layer carries `stem_mix`, separates/loads its 4 local stems
/// (`vocals`, `drums`, `bass`, `other`) via `kino-ml::stems::StemSeparator` + bounded
/// `cache/stems` (512 MiB LRU) and attaches them through `AudioMixer::from_scene_with_stems`.
pub fn scene_sound_with_config(
    library: &MediaLibrary,
    scene: &Scene,
    cache: &DecodedClipCache,
    config: MixerConfig,
) -> SceneMix {
    let find = |src: &str| {
        let path = library.media_path(&parse_media_source(src)?.id);
        path.is_file().then_some(path)
    };
    let needs_stems = scene.layers.iter().any(|layer| {
        layer.visible
            && !layer.src.is_empty()
            && matches!(layer.layer_type, LayerType::Audio | LayerType::Video)
            && layer.stem_mix.is_some()
    });
    if !needs_stems {
        return AudioMixer::from_scene(scene, find, cache, config);
    }

    let data_dir = library.media_root().parent().map(Path::to_path_buf);
    let separator: RefCell<Option<StemSeparator>> = RefCell::new(None);
    let find_stems = |layer: &Layer| -> Option<ExternalStemBuffers> {
        layer.stem_mix.as_ref()?;
        let media = parse_media_source(&layer.src)?;
        let path = library.media_path(&media.id);
        let meta = std::fs::metadata(&path).ok()?;
        let stamp = FileStamp {
            id: media.id,
            size: meta.len(),
            modified: meta.modified().ok(),
        };
        let cache_key = sha256_cache_key("stems", &stamp, 0, 0, 0);

        if let Some(ref dir) = data_dir
            && let Ok(paths) = stem_cache_paths(dir, &cache_key)
            && paths.all_exist()
            && let Ok(buffers) = ExternalStemBuffers::from_paths(
                &paths.vocals,
                &paths.drums,
                &paths.bass,
                &paths.other,
                cache,
            )
        {
            return Some(buffers);
        }

        let audio = cache.get_or_decode(&path).ok()?;
        if audio.left.is_empty() {
            return None;
        }
        let mut sep_slot = separator.borrow_mut();
        let sep = sep_slot.get_or_insert_with(|| {
            let dir = data_dir.as_deref().unwrap_or_else(|| Path::new("."));
            StemSeparator::new(dir)
        });
        let result = if let Some(ref dir) = data_dir {
            let res = sep
                .separate_or_load(
                    dir,
                    &cache_key,
                    &audio.left,
                    &audio.right,
                    audio.sample_rate,
                )
                .ok()?;
            if res.backend != StemBackend::DiskCache {
                let _ = CachePruner::new(dir).prune_stems(None, None, now_epoch_ms());
            }
            res
        } else {
            sep.separate_stereo(&audio.left, &audio.right, audio.sample_rate)
                .ok()?
        };
        Some(separated_stems_to_buffers(&result.stems))
    };

    AudioMixer::from_scene_with_stems(scene, find, find_stems, cache, config)
}

fn stem_to_stereo_audio(stem: &StereoStem) -> Arc<StereoAudio> {
    Arc::new(StereoAudio::new(
        stem.left.clone(),
        stem.right.clone(),
        stem.sample_rate,
        stem.sample_rate,
        2,
    ))
}

fn separated_stems_to_buffers(stems: &SeparatedStems) -> ExternalStemBuffers {
    ExternalStemBuffers::new(
        stem_to_stereo_audio(&stems.vocals),
        stem_to_stereo_audio(&stems.drums),
        stem_to_stereo_audio(&stems.bass),
        stem_to_stereo_audio(&stems.other),
    )
}

fn working_depth_size(layer_w: f64, layer_h: f64) -> (u32, u32) {
    let w = if layer_w.is_finite() && layer_w > 1.0 {
        layer_w
    } else {
        640.0
    };
    let h = if layer_h.is_finite() && layer_h > 1.0 {
        layer_h
    } else {
        360.0
    };
    let max_dim = w.max(h);
    let scale = if max_dim > f64::from(MAX_DEPTH_WORK_DIM) {
        f64::from(MAX_DEPTH_WORK_DIM) / max_dim
    } else {
        1.0
    };
    (
        (w * scale)
            .round()
            .clamp(16.0, f64::from(MAX_DEPTH_WORK_DIM)) as u32,
        (h * scale)
            .round()
            .clamp(16.0, f64::from(MAX_DEPTH_WORK_DIM)) as u32,
    )
}

fn unpremultiply_if_needed(frame: &ExternalRgbaFrame) -> Cow<'_, [u8]> {
    if !frame.premultiplied {
        return Cow::Borrowed(&frame.rgba);
    }
    let has_semi_alpha = frame
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .any(|px| px[3] > 0 && px[3] < 255);
    if !has_semi_alpha {
        return Cow::Borrowed(&frame.rgba);
    }
    let mut out = Vec::with_capacity(frame.rgba.len());
    for px in frame.rgba.as_chunks::<4>().0 {
        let a = px[3];
        if a == 0 || a == 255 {
            out.extend_from_slice(px);
        } else {
            let af = f32::from(a) / 255.0;
            out.push((f32::from(px[0]) / af).clamp(0.0, 255.0).round() as u8);
            out.push((f32::from(px[1]) / af).clamp(0.0, 255.0).round() as u8);
            out.push((f32::from(px[2]) / af).clamp(0.0, 255.0).round() as u8);
            out.push(a);
        }
    }
    Cow::Owned(out)
}

fn sha256_cache_key(prefix: &str, file: &FileStamp, frame_bucket: u64, w: u32, h: u32) -> String {
    let mod_ms = file
        .modified
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0u128, |d| d.as_millis());
    let mut hasher = Sha256::new();
    hasher.update(prefix.as_bytes());
    hasher.update(b":");
    hasher.update(file.id.as_bytes());
    hasher.update(b":");
    hasher.update(file.size.to_le_bytes());
    hasher.update(mod_ms.to_le_bytes());
    hasher.update(frame_bucket.to_le_bytes());
    hasher.update(w.to_le_bytes());
    hasher.update(h.to_le_bytes());
    let digest = format!("{:x}", hasher.finalize());
    format!("{prefix}_{}", &digest[..32])
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// What a scene sounds like: every audible layer with its timing, volume moves and filters.
pub fn scene_sound(library: &MediaLibrary, scene: &Scene, cache: &DecodedClipCache) -> SceneMix {
    scene_sound_with_config(library, scene, cache, MixerConfig::default())
}

/// A decoder made for a slightly different size still fits: a layer that grows or shrinks over
/// time does not start a new one on every frame.
fn big_enough(have: (u32, u32), need: (u32, u32), source: (u32, u32)) -> bool {
    have == source && need.0 * 2 > have.0
        || (f64::from(have.0) >= f64::from(need.0) * 0.95
            && f64::from(have.0) <= f64::from(need.0) * 1.6)
}

/// The size a clip's frame is read at, to be drawn at `size`.
fn read_size(source: (u32, u32), size: (u32, u32)) -> (u32, u32) {
    let need = fit::contain_size(source, size.0, size.1);
    let step = (0..3)
        .rev()
        .map(|half| SMALL_LONG_EDGE >> half)
        .find(|&edge| need.0.max(need.1) <= edge);
    step.map_or(need, |edge| fit::contain_size(source, edge, edge))
}

fn ring_frames(size: (u32, u32)) -> usize {
    let bytes = (size.0 as usize * size.1 as usize * 4).max(1);
    (CLIP_RING_BYTES / bytes).clamp(2, 30)
}

fn hash_of(value: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

fn collect_fonts(layer: &Layer, sources: &mut BTreeSet<String>, families: &mut BTreeSet<String>) {
    if layer.layer_type != LayerType::Text {
        return;
    }
    let mut note = |source: Option<&str>, family: Option<&str>| {
        match source.filter(|s| !s.is_empty()) {
            Some(source) => sources.insert(source.to_string()),
            None => family.is_some_and(|f| families.insert(f.to_string())),
        };
    };
    note(Some(&layer.font_source), Some(&layer.font_family));
    for style in layer.text_style_ranges.iter().flatten() {
        note(
            style.style.font_source.as_deref(),
            style.style.font_family.as_deref(),
        );
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use kino_render_gpu::RenderFrameOptions;

    #[tokio::test]
    async fn a_library_picture_is_drawn_and_a_missing_one_is_named() {
        let root = std::env::temp_dir().join(format!("kino-stage-{}", uuid::Uuid::new_v4()));
        let library = MediaLibrary::open(root.join("media")).unwrap();
        let red = root.join("red.svg");
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><rect width="64" height="64" fill="#f00"/></svg>"##;
        std::fs::write(&red, svg).unwrap();
        let made = crate::media_import::import_media_file(&library, &red, None, None)
            .await
            .unwrap();

        let mut document = kino_schema::create_document();
        let scene = &mut document.scenes[0];
        (scene.width, scene.height) = (64.0, 64.0);
        let mut picture = kino_schema::create_layer(LayerType::Image);
        (picture.x, picture.y, picture.width, picture.height) = (0.0, 0.0, 64.0, 64.0);
        picture.src = made.record.src.clone().unwrap();
        let mut gone = picture.clone();
        (gone.id, gone.name) = ("gone".to_string(), "Photo".to_string());
        gone.src = "/api/media/00000000-0000-4000-8000-000000000000.png".to_string();
        scene.layers = vec![gone, picture];
        let scene_id = scene.id.clone();

        let media = StageMedia::new(&library);
        let mut compositor = media.compositor(&document).unwrap();
        let frame = compositor
            .render_frame_rgba(
                &document,
                &scene_id,
                0.0,
                &RenderFrameOptions::default(),
                Some(&media),
            )
            .unwrap();
        let center = &frame[(32 * 64 + 32) * 4..][..3];
        assert!(center[0] > 200 && center[1] < 60, "{center:?}");
        let problems = media.problems();
        assert!(
            problems.len() == 1 && problems[0].contains("Photo"),
            "{problems:?}"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn a_clip_read_now_earlier_and_later_does_not_start_its_decoder_again() {
        let root = std::env::temp_dir().join(format!("kino-stage-{}", uuid::Uuid::new_v4()));
        let library = MediaLibrary::open(root.join("media")).unwrap();
        let file = root.join("clip.mp4");
        // Every frame is a gray of its own.
        let made = std::process::Command::new(kino_schema::tools::media_tool("ffmpeg"))
            .args(["-v", "error", "-f", "lavfi", "-i"])
            .arg("color=black:s=400x400:r=30:d=6,format=gray,geq=lum=16+N,format=yuv420p")
            .arg(&file)
            .status()
            .unwrap();
        assert!(made.success());
        let made = crate::media_import::import_media_file(&library, &file, None, None)
            .await
            .unwrap();
        let src = made.record.src.clone().unwrap();
        // One decoder follows the frame shown now, the other the one that comes into reach. Small
        // frames are all kept: none is read twice, and another layer needs no decoder.
        for (side, decoders) in [(400, (2, 177)), (64, (2, 136))] {
            let media = StageMedia::new(&library);
            let level = |frame: usize| {
                let time = frame as f64 / 30.0;
                let shown = media.clip_frame("clip", &src, time, (side, side)).unwrap();
                i32::from(shown.rgba[((shown.width * shown.height + shown.width) * 2) as usize])
            };
            // What a program with 48 earlier and 48 later frames asks for, more than one decoder
            // keeps: all of them first, then the frame shown now and the one that comes into reach.
            let mut seen = vec![(50, level(50))];
            seen.extend((3..=98).map(|n| (n, level(n))));
            for now in 51..=90 {
                seen.extend([now, now + 48].map(|n| (n, level(n))));
            }
            for (frame, level) in seen {
                let right = 16 + frame as i32;
                assert!(
                    (level - right).abs() <= 1,
                    "frame {frame} is {level}, not {right}"
                );
            }
            if side == 64 {
                // Nor does a slightly larger one.
                media.clip_frame("other", &src, 2.0, (76, 76)).unwrap();
            }
            // Copies of the clip show the frame that is there.
            for copy in 0..12 {
                let name = format!("copy {copy}");
                media.clip_frame(&name, &src, 3.0, (side, side)).unwrap();
            }
            let (started, read) = media.opened().decoded;
            assert_eq!(
                (started, read),
                decoders,
                "decoders started and frames read"
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A Canvas2D script whose color follows `progress` and a random number, so a host that did
    /// not fix its random numbers per frame would draw two different pictures for one time.
    pub(crate) const PROGRESS_SCRIPT: &str = "export default function setup(layer) {\n  const g = layer.canvas.getContext('2d');\n  return (frame) => {\n    const noise = Math.floor(Math.random() * 40);\n    g.fillStyle = `rgb(${noise} 220 ${Math.round(frame.progress * 255)})`;\n    g.fillRect(0, 0, layer.width, layer.height);\n  };\n}\n";

    /// A 64 by 64, 4 s scene filled by one script layer; `None` (and a line saying so) when
    /// this build has no `kino-script-host` to run it.
    pub(crate) fn script_scene(name: &str) -> Option<Document> {
        if kino_platform::WkWebViewScriptHost::discover_binary(None).is_none() {
            eprintln!("skipped: this build has no kino-script-host");
            return None;
        }
        let mut document = kino_schema::create_document();
        let scene = &mut document.scenes[0];
        (scene.width, scene.height, scene.duration) = (64.0, 64.0, 4.0);
        let mut script = kino_schema::create_layer(LayerType::Script);
        (script.x, script.y, script.width, script.height) = (0.0, 0.0, 64.0, 64.0);
        script.name = name.to_string();
        script.script = Some(PROGRESS_SCRIPT.to_string());
        scene.layers = vec![script];
        Some(document)
    }

    #[test]
    fn a_script_layer_draws_the_same_picture_for_the_same_time() {
        let Some(document) = script_scene("Progress") else {
            return;
        };
        let root = std::env::temp_dir().join(format!("kino-stage-{}", uuid::Uuid::new_v4()));
        let library = MediaLibrary::open(root.join("media")).unwrap();
        let media = StageMedia::new(&library);
        let at = |document: &Document, time: f64| {
            let mut compositor = media.compositor(document).unwrap();
            let frame = compositor
                .render_frame_rgba(
                    document,
                    &document.scenes[0].id,
                    time,
                    &RenderFrameOptions::default(),
                    Some(&media),
                )
                .unwrap();
            frame[(32 * 64 + 32) * 4..][..3].to_vec()
        };
        let start = at(&document, 0.0);
        let middle = at(&document, 2.0);
        assert!(start[1] > 200 && start[2] < 10, "{start:?}");
        assert!((120..=135).contains(&middle[2]), "{middle:?}");
        // Renamed, the layer is mounted and drawn again (no cached frame): the same pixels.
        let mut renamed = document.clone();
        renamed.scenes[0].layers[0].name = "Progress again".to_string();
        assert_eq!(at(&renamed, 2.0), middle);
        assert!(media.problems().is_empty(), "{:?}", media.problems());
        // A script that throws is named with its words, time and phase.
        let mut broken = document.clone();
        broken.scenes[0].layers[0].script = Some(PROGRESS_SCRIPT.replace("g.fillRect", "nope"));
        at(&broken, 1.0);
        assert_eq!(
            media.problems(),
            [
                r#"script layer "Progress": ReferenceError: Can't find variable: nope at 1.00 s (draw)"#
            ]
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
