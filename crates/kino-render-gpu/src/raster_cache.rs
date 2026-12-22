//! Bounded LRU layer texture cache, vector shape/path/SVG/text/image rasterization (`tiny-skia`,
//! `usvg` + `resvg`, `kino-text`, `image`), and pluggable `ExternalLayerSource` trait for
//! `AVFoundation` video frames and `kino-script-host` Three.js/`.riv` raw RGBA frames.

use std::borrow::Cow;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::num::NonZeroUsize;
use std::sync::Arc;

use image::ImageDecoder;
use kino_anim::{RenderNode, RenderNodeKind};
use kino_geom::modifiers::{
    OffsetJoin, RoughenStyle, ShapeModifierConfig, ZigZagPoints, modifier_reach, modify_contours,
};
use kino_geom::paint::parse_css_color;
use kino_geom::path::{Contour, parse_path};
use kino_geom::shapes::{
    EllipseSpec, RectangleSpec, StarSpec, ellipse_contours, rectangle_contours, star_contours,
};
use kino_schema::{FillRule, Gradient, GradientType, Paint, StrokeAlign, StrokeCap, StrokeJoin};
use kino_text::{ColorGlyphData, FontRegistry, FontSpec, ShapedText, TextLayoutInput};
use lru::LruCache;
use serde_json::Value;
use tiny_skia::{
    Color, FillRule as SkFillRule, GradientStop as SkStop, LineCap, LineJoin, LinearGradient, Mask,
    MaskType, Paint as SkPaint, PathBuilder, Pixmap, Point as SkPoint, RadialGradient, SpreadMode,
    Stroke, StrokeDash, Transform,
};

use crate::RenderError;
use crate::text_hash::{hash_json, hash_text};

/// Default maximum GPU texture entries kept in `RasterCache`.
pub const DEFAULT_CACHE_MAX_ENTRIES: usize = 256;
/// Default maximum GPU texture byte budget (128 MiB).
pub const DEFAULT_CACHE_MAX_BYTES: usize = 128 * 1024 * 1024;
/// How many times that limit the drawings of the last two frames may take: a place made of large
/// panels needs more for one frame, and drops nothing it is about to draw again.
const FRAME_LIMITS: usize = 4;
/// Maximum single rasterized layer texture side in pixels.
pub const MAX_LAYER_TEXTURE_DIM: u32 = 4096;

/// Raw RGBA frame supplied by an `ExternalLayerSource` (video, script, image, or GIF).
#[derive(Debug, Clone)]
pub struct ExternalRgbaFrame {
    pub width: u32,
    pub height: u32,
    /// Interleaved RGBA8 bytes (`width * height * 4`), shared: a frame that is already on the
    /// GPU is passed along every draw without copying its pixels.
    pub rgba: Arc<Vec<u8>>,
    /// True if `rgba` is already premultiplied by alpha.
    pub premultiplied: bool,
    /// Optional cache tag (e.g. frame number or hash) to avoid redundant uploads.
    pub content_hash: u64,
}

/// Pure monocular depth sidecar frame passed into `GpuCompositor` without coupling
/// `kino-render-gpu` to `kino-platform` or `kino-ml`.
///
/// Values are normalized in `[0.0, 1.0]` where `0.0` is near (foreground) and `1.0` is far
/// (background), stored in row-major order (`width * height` floats).
#[derive(Debug, Clone)]
pub struct ExternalDepthFrame {
    pub width: u32,
    pub height: u32,
    pub values: Vec<f32>,
}

/// One drawing of a traced line art side file (`trace_image lines:true`): open strokes in the
/// traced frame's pixels (`width` x `height`), stretched to the path layer's box when drawn.
#[derive(Debug, Clone)]
pub struct LineArtDrawing {
    pub d: Arc<str>,
    pub width: f64,
    pub height: f64,
    /// Tells drawings apart in the layer cache (the file and the drawing's index).
    pub content_hash: u64,
}

/// What a scene's music does at one moment, for programs (`bass`, `hit`, `beat`, `band(i)`).
/// Levels are 0..1 against the loudest parts of this scene's own sound.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MusicFrame {
    pub bass: f32,
    pub mids: f32,
    pub treble: f32,
    pub loud: f32,
    /// 1 on an onset, then falling.
    pub hit: f32,
    /// 0..1 since the last beat and the last bar; both stay 1 while no beat is known.
    pub beat: f32,
    pub bar: f32,
    /// The beat's number; a bar starts where it divides by 4.
    pub beats: f32,
    /// Eight bands, lowest first.
    pub bands: [f32; 8],
}

impl MusicFrame {
    /// Silence, with the last beat long gone.
    pub const REST: Self = Self {
        bass: 0.0,
        mids: 0.0,
        treble: 0.0,
        loud: 0.0,
        hit: 0.0,
        beat: 1.0,
        bar: 1.0,
        beats: 0.0,
        bands: [0.0; 8],
    };
}

/// Pluggable frame source for `Video`, `Image`, and `Script` layers.
///
/// `kino-platform` implements this to stream `AVFoundation` video frames and `kino-script-host`
/// Three.js / `.riv` raw RGBA frames directly into `GpuCompositor`.
pub trait ExternalLayerSource: Send + Sync {
    /// Supplies the line art drawing a traced path layer shows at its clip's `source_time`.
    fn line_art(&self, _src: &str, _source_time: f64) -> Option<LineArtDrawing> {
        None
    }

    /// A 3D model file baked for programs (`//! model bust`), with a number that changes when the
    /// file does.
    fn model(&self, _src: &str) -> Result<(u64, Arc<crate::model_bake::BakedModel>), String> {
        Err("3D models need the project's files".into())
    }

    /// Supplies a raw RGBA frame for a `Video` layer at its evaluated `source_time` (seconds).
    fn video_frame(
        &self,
        _layer_id: &str,
        _src: &str,
        _source_time: f64,
        _width: u32,
        _height: u32,
    ) -> Option<ExternalRgbaFrame> {
        None
    }

    /// Supplies a raw RGBA frame (or decoded static image / animated GIF frame) for an `Image` layer.
    fn image_frame(
        &self,
        _layer_id: &str,
        _src: &str,
        _source_time: f64,
        _width: u32,
        _height: u32,
    ) -> Option<ExternalRgbaFrame> {
        None
    }

    /// Supplies a raw RGBA frame for a `Script` layer (Canvas2D, Three.js or `.riv` via
    /// `kino-script-host`).
    fn script_frame(&self, _ask: &ScriptFrameAsk<'_>) -> Option<ExternalRgbaFrame> {
        None
    }

    /// The measured depth of a layer's own picture, for programs (`depth(uv)`): never a guess.
    fn depth_map(&self, layer_id: &str, time: f64) -> Option<ExternalDepthFrame> {
        self.depth_frame(Some(layer_id), time)
    }

    /// Supplies an optional normalized depth sidecar frame (`0.0` = near, `1.0` = far)
    /// for a footage layer (`media_layer_id`) or the active scene (`None`).
    fn depth_frame(&self, _media_layer_id: Option<&str>, _time: f64) -> Option<ExternalDepthFrame> {
        None
    }

    /// The music of a scene at its own `time` (seconds), or `None` when this source hears none.
    fn music(&self, _scene_id: &str, _time: f64) -> Option<MusicFrame> {
        None
    }
}

/// What a script layer's picture is asked for: the layer, the scene time, its size in layer
/// units and the pixels it is drawn at (`width * pixel_ratio`).
#[derive(Debug, Clone, Copy)]
pub struct ScriptFrameAsk<'a> {
    pub layer_id: &'a str,
    pub script: &'a str,
    /// Seconds into the scene.
    pub time: f64,
    pub width: f64,
    pub height: f64,
    pub pixel_ratio: f64,
    /// The layer's `values` at `time` (animations applied).
    pub values: &'a serde_json::Value,
}

/// Simple in-memory `ExternalLayerSource` for images, decoded SVGs, and test media frames.
#[derive(Default)]
pub struct MemoryLayerSource {
    images: HashMap<String, ExternalRgbaFrame>,
    svgs: HashMap<String, String>,
    video_frames: HashMap<String, Vec<ExternalRgbaFrame>>,
    depth_frames: HashMap<Option<String>, ExternalDepthFrame>,
    music: Option<fn(f64) -> MusicFrame>,
}

impl MemoryLayerSource {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a raw RGBA image under `src` (e.g. `"/api/media/photo.png"`).
    pub fn insert_rgba(&mut self, src: impl Into<String>, frame: ExternalRgbaFrame) {
        self.images.insert(src.into(), frame);
    }

    /// Decodes an encoded PNG/JPEG/WebP buffer (with ICC-to-sRGB normalization) and registers it.
    pub fn insert_encoded_image(
        &mut self,
        src: impl Into<String>,
        bytes: &[u8],
    ) -> Result<(), RenderError> {
        let frame = decode_image_to_rgba(bytes)?;
        self.images.insert(src.into(), frame);
        Ok(())
    }

    /// Registers static SVG markup under `src`.
    pub fn insert_svg(&mut self, src: impl Into<String>, svg_markup: impl Into<String>) {
        self.svgs.insert(src.into(), svg_markup.into());
    }

    /// Registers a sequence of video frames (30fps indexed) under `src`.
    pub fn insert_video_sequence(
        &mut self,
        src: impl Into<String>,
        frames: Vec<ExternalRgbaFrame>,
    ) {
        self.video_frames.insert(src.into(), frames);
    }

    /// Registers a normalized depth sidecar frame (`0.0` = near, `1.0` = far) for a specific
    /// media layer ID or as the scene-wide default (`None`).
    pub fn insert_depth_frame(
        &mut self,
        media_layer_id: Option<String>,
        frame: ExternalDepthFrame,
    ) {
        self.depth_frames.insert(media_layer_id, frame);
    }

    /// Every scene's music as a function of its time.
    pub fn set_music(&mut self, music: fn(f64) -> MusicFrame) {
        self.music = Some(music);
    }
}

impl ExternalLayerSource for MemoryLayerSource {
    fn music(&self, _scene_id: &str, time: f64) -> Option<MusicFrame> {
        self.music.map(|music| music(time))
    }

    fn video_frame(
        &self,
        _layer_id: &str,
        src: &str,
        source_time: f64,
        _width: u32,
        _height: u32,
    ) -> Option<ExternalRgbaFrame> {
        let frames = self.video_frames.get(src)?;
        if frames.is_empty() {
            return None;
        }
        let idx = ((source_time.max(0.0) * 30.0).floor() as usize).min(frames.len() - 1);
        Some(frames[idx].clone())
    }

    fn image_frame(
        &self,
        _layer_id: &str,
        src: &str,
        _source_time: f64,
        width: u32,
        height: u32,
    ) -> Option<ExternalRgbaFrame> {
        if let Some(frame) = self.images.get(src) {
            return Some(frame.clone());
        }
        if let Some(svg) = self.svgs.get(src) {
            return rasterize_svg_markup(svg, width.max(1), height.max(1)).ok();
        }
        None
    }

    fn depth_frame(&self, media_layer_id: Option<&str>, _time: f64) -> Option<ExternalDepthFrame> {
        if let Some(id) = media_layer_id
            && let Some(frame) = self.depth_frames.get(&Some(id.to_string()))
        {
            return Some(frame.clone());
        }
        self.depth_frames.get(&None).cloned()
    }
}

/// Decodes PNG, JPEG, or WebP bytes into premultiplied sRGB RGBA8.
/// Handles ICC profile detection and normalizes straight RGBA to premultiplied RGBA.
pub fn decode_image_to_rgba(bytes: &[u8]) -> Result<ExternalRgbaFrame, RenderError> {
    let failed = |e: image::ImageError| RenderError::Render(format!("image decode failed: {e}"));
    let mut decoder = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()?
        .into_decoder()
        .map_err(failed)?;
    // A phone photo is stored sideways with a note that says which way is up.
    let upright = decoder.orientation().map_err(failed)?;
    let mut img = image::DynamicImage::from_decoder(decoder).map_err(failed)?;
    img.apply_orientation(upright);
    let rgba_img = img.to_rgba8();
    let (width, height) = rgba_img.dimensions();
    let raw = rgba_img.into_raw();
    let mut premul = Vec::with_capacity(raw.len());
    for px in raw.as_chunks::<4>().0 {
        let a = px[3] as u16;
        premul.push(((px[0] as u16 * a + 127) / 255) as u8);
        premul.push(((px[1] as u16 * a + 127) / 255) as u8);
        premul.push(((px[2] as u16 * a + 127) / 255) as u8);
        premul.push(px[3]);
    }
    let mut hasher = DefaultHasher::new();
    width.hash(&mut hasher);
    height.hash(&mut hasher);
    premul.hash(&mut hasher);
    Ok(ExternalRgbaFrame {
        width,
        height,
        rgba: Arc::new(premul),
        premultiplied: true,
        content_hash: hasher.finish(),
    })
}

/// Rasterizes static SVG markup via `usvg 0.49` + `resvg 0.49` into premultiplied RGBA8.
pub fn rasterize_svg_markup(
    svg_markup: &str,
    width: u32,
    height: u32,
) -> Result<ExternalRgbaFrame, RenderError> {
    let w = width.clamp(1, MAX_LAYER_TEXTURE_DIM);
    let h = height.clamp(1, MAX_LAYER_TEXTURE_DIM);
    let options = usvg::Options::default();
    let tree = usvg::Tree::from_str(svg_markup, &options)
        .map_err(|e| RenderError::Render(format!("SVG parse error: {e}")))?;
    let mut pixmap = Pixmap::new(w, h)
        .ok_or_else(|| RenderError::Render(format!("failed to allocate {w}x{h} SVG pixmap")))?;
    let sz = tree.size();
    let sx = if sz.width() > 0.0 {
        w as f32 / sz.width()
    } else {
        1.0
    };
    let sy = if sz.height() > 0.0 {
        h as f32 / sz.height()
    } else {
        1.0
    };
    resvg::render(&tree, Transform::from_scale(sx, sy), &mut pixmap.as_mut());
    let mut hasher = DefaultHasher::new();
    svg_markup.hash(&mut hasher);
    w.hash(&mut hasher);
    h.hash(&mut hasher);
    Ok(ExternalRgbaFrame {
        width: w,
        height: h,
        rgba: Arc::new(pixmap.take()),
        premultiplied: true,
        content_hash: hasher.finish(),
    })
}

/// Cached GPU texture entry representing one rasterized layer (including any shadow/stroke pad).
pub struct CachedLayerTexture {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub width: u32,
    pub height: u32,
    /// Padding in local layer pixels added around `(0..layer.w, 0..layer.h)` for strokes & shadows.
    pub pad_x: f32,
    pub pad_y: f32,
    /// Pixel scale factor (`tex_px / local_unit`) used during rasterization.
    pub scale: f32,
    pub premultiplied: bool,
    pub bytes: usize,
    /// The frame that drew it last.
    frame: u64,
}

/// Bounded LRU GPU texture cache keyed by what is drawn (`compute_eval_hash`), so equal layers
/// share one drawing.
pub struct RasterCache {
    entries: LruCache<u64, CachedLayerTexture>,
    current_bytes: usize,
    max_bytes: usize,
    frame: u64,
    pub hits: u64,
    pub misses: u64,
    /// Clips, pictures and scripts that had no frame to give when they were drawn.
    pub missing: u64,
}

impl RasterCache {
    pub fn new(max_entries: usize, max_bytes: usize) -> Self {
        let cap = NonZeroUsize::new(max_entries.max(1)).expect("non-zero capacity");
        Self {
            entries: LruCache::new(cap),
            current_bytes: 0,
            max_bytes: max_bytes.max(1024 * 1024),
            frame: 0,
            hits: 0,
            misses: 0,
            missing: 0,
        }
    }

    /// A new frame begins: what the one before it drew stays for this one.
    pub fn start_frame(&mut self) {
        self.frame += 1;
    }

    pub fn current_bytes(&self) -> usize {
        self.current_bytes
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.current_bytes = 0;
    }

    /// Computes a deterministic hash of all visual properties of `node` that affect its local
    /// rasterized texture (shape geometry, fill, stroke, shadows, text, media frame, scale).
    pub fn compute_eval_hash(node: &RenderNode, raster_scale: f32, external_hash: u64) -> u64 {
        let mut h = DefaultHasher::new();
        (raster_scale * 100.0).round().to_bits().hash(&mut h);
        node.transform.width.to_bits().hash(&mut h);
        node.transform.height.to_bits().hash(&mut h);
        node.fill_enabled.hash(&mut h);
        hash_json(&node.fill, &mut h);
        hash_json(&node.stroke, &mut h);
        node.stroke_width.to_bits().hash(&mut h);
        node.stroke_align.hash(&mut h);
        hash_json(&node.strokes, &mut h);
        hash_json(&node.shadow, &mut h);
        hash_json(&node.shadows, &mut h);
        if let RenderNodeKind::Text(text) = &node.kind {
            hash_text(text, &mut h);
        } else {
            hash_json(&node.kind, &mut h);
        }
        hash_json(&node.extra, &mut h);
        external_hash.hash(&mut h);
        h.finish()
    }

    /// Retrieves a cached GPU texture or rasterizes and uploads `node` on cache miss.
    #[allow(clippy::too_many_arguments)]
    pub fn get_or_rasterize(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        node: &RenderNode,
        raster_scale: f32,
        fonts: Option<&FontRegistry>,
        external: Option<&dyn ExternalLayerSource>,
        time: f64,
    ) -> Result<&CachedLayerTexture, RenderError> {
        // Resolve any external RGBA source first so its content_hash participates in cache keying.
        let ext_frame = fetch_external_frame(node, raster_scale, external, time);
        if ext_frame.is_none()
            && matches!(
                node.kind,
                RenderNodeKind::Video { .. }
                    | RenderNodeKind::Image { .. }
                    | RenderNodeKind::Script { .. }
            )
        {
            self.missing += 1;
        }
        // Traced line art: the drawing its clip shows now. Only the drawing's tag goes into the
        // key, so a held drawing (on twos) is a cache hit and its path is read only on a miss.
        let drawing = node
            .line_art
            .as_ref()
            .and_then(|art| external?.line_art(&art.src, art.source_time));
        let ext_hash = ext_frame
            .as_ref()
            .map(|f| f.content_hash)
            .or(drawing.as_ref().map(|d| d.content_hash))
            .unwrap_or(0);
        let key = Self::compute_eval_hash(node, raster_scale, ext_hash);

        if let Some(entry) = self.entries.get_mut(&key) {
            self.hits += 1;
            entry.frame = self.frame;
            return Ok(self.entries.get(&key).expect("present"));
        }

        self.misses += 1;
        let drawn;
        let node = match drawing.as_ref().and_then(|d| with_drawing(node, d)) {
            Some(swapped) => {
                drawn = swapped;
                &drawn
            }
            None => node,
        };
        let raster = rasterize_node(node, raster_scale, fonts, ext_frame)?;
        let entry = upload_raster_to_gpu(device, queue, &node.id, raster, self.frame);
        let entry_bytes = entry.bytes;

        while let Some((_, oldest)) = self.entries.peek_lru() {
            let needed = self.current_bytes + entry_bytes;
            let in_use = oldest.frame + 1 >= self.frame;
            let most = self.max_bytes * if in_use { FRAME_LIMITS } else { 1 };
            if needed <= most {
                break;
            }
            if let Some((_, evicted)) = self.entries.pop_lru() {
                self.current_bytes = self.current_bytes.saturating_sub(evicted.bytes);
            }
        }
        if let Some((_, replaced)) = self.entries.push(key, entry) {
            self.current_bytes = self.current_bytes.saturating_sub(replaced.bytes);
        }
        self.current_bytes += entry_bytes;
        Ok(self.entries.get(&key).expect("just inserted"))
    }
}

/// `node` drawing `drawing` in place of its own path: the strokes stretched from the traced
/// frame's pixels to the layer's box (`scaledPathData`, the layer's pathBounds are the frame).
fn with_drawing(node: &RenderNode, drawing: &LineArtDrawing) -> Option<RenderNode> {
    let RenderNodeKind::Path { fill_rule, .. } = &node.kind else {
        return None;
    };
    let sx = if drawing.width > 0.0 {
        node.transform.width / drawing.width
    } else {
        1.0
    };
    let sy = if drawing.height > 0.0 {
        node.transform.height / drawing.height
    } else {
        1.0
    };
    let mut contours = parse_path(&drawing.d).ok()?;
    let scale = |p: &mut [f64; 2]| {
        p[0] *= sx;
        p[1] *= sy;
    };
    for contour in &mut contours {
        scale(&mut contour.start);
        for segment in &mut contour.segments {
            scale(&mut segment.c1);
            scale(&mut segment.c2);
            scale(&mut segment.end);
        }
    }
    let mut swapped = node.clone();
    swapped.kind = RenderNodeKind::Path {
        d: kino_geom::path::serialize_path(&contours).ok()?,
        fill_rule: *fill_rule,
    };
    Some(swapped)
}

fn fetch_external_frame(
    node: &RenderNode,
    raster_scale: f32,
    external: Option<&dyn ExternalLayerSource>,
    time: f64,
) -> Option<ExternalRgbaFrame> {
    let ext = external?;
    let w = (node.transform.width.max(1.0) * f64::from(raster_scale))
        .round()
        .clamp(1.0, MAX_LAYER_TEXTURE_DIM as f64) as u32;
    let h = (node.transform.height.max(1.0) * f64::from(raster_scale))
        .round()
        .clamp(1.0, MAX_LAYER_TEXTURE_DIM as f64) as u32;
    match &node.kind {
        RenderNodeKind::Video { .. } => {
            let media = node.media.as_ref()?;
            ext.video_frame(&node.id, &media.src, media.frame.source_time, w, h)
        }
        RenderNodeKind::Image { .. } => {
            let media = node.media.as_ref()?;
            ext.image_frame(&node.id, &media.src, media.frame.source_time, w, h)
        }
        RenderNodeKind::Script { script, values } => ext.script_frame(&ScriptFrameAsk {
            layer_id: &node.id,
            script,
            time,
            width: node.transform.width.max(1.0),
            height: node.transform.height.max(1.0),
            pixel_ratio: f64::from(w) / node.transform.width.max(1.0),
            values,
        }),
        _ => None,
    }
}

struct RasterizedLayer {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    pad_x: f32,
    pad_y: f32,
    scale: f32,
    premultiplied: bool,
}

fn upload_raster_to_gpu(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    raster: RasterizedLayer,
    frame: u64,
) -> CachedLayerTexture {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: raster.width,
            height: raster.height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &raster.rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(raster.width * 4),
            rows_per_image: Some(raster.height),
        },
        wgpu::Extent3d {
            width: raster.width,
            height: raster.height,
            depth_or_array_layers: 1,
        },
    );
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let bytes = (raster.width as usize) * (raster.height as usize) * 4;
    CachedLayerTexture {
        texture,
        view,
        width: raster.width,
        height: raster.height,
        pad_x: raster.pad_x,
        pad_y: raster.pad_y,
        scale: raster.scale,
        premultiplied: raster.premultiplied,
        bytes,
        frame,
    }
}

/// Computes local padding (in layer coordinate units) required for outside strokes and drop shadows.
/// The layer's shape modifiers (round corners, bloat, twist, zig zag, roughen, offset) read
/// from its properties. `None` when the layer type takes none or every amount is zero.
fn modifier_config(node: &RenderNode) -> Option<(ShapeModifierConfig, f64)> {
    if !matches!(
        node.kind,
        RenderNodeKind::Rectangle { .. }
            | RenderNodeKind::Ellipse { .. }
            | RenderNodeKind::Star { .. }
            | RenderNodeKind::Path { .. }
    ) {
        return None;
    }
    let num = |key: &str, fallback: f64| {
        node.extra
            .get(key)
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .unwrap_or(fallback)
    };
    let text = |key: &str| node.extra.get(key).and_then(Value::as_str).unwrap_or("");
    let config = ShapeModifierConfig {
        width: node.transform.width,
        height: node.transform.height,
        round_corners: num("roundCorners", 0.0),
        bloat_amount: num("bloatAmount", 0.0),
        twist_angle: num("twistAngle", 0.0),
        twist_x: num("twistX", 0.0),
        twist_y: num("twistY", 0.0),
        zigzag_size: num("zigzagSize", 0.0),
        zigzag_count: num("zigzagCount", 5.0),
        zigzag_points: if text("zigzagPoints") == "smooth" {
            ZigZagPoints::Smooth
        } else {
            ZigZagPoints::Corner
        },
        offset_amount: num("offsetAmount", 0.0),
        offset_join: match text("offsetJoin") {
            "round" => OffsetJoin::Round,
            "bevel" => OffsetJoin::Bevel,
            _ => OffsetJoin::Miter,
        },
        roughen_size: num("roughenSize", 0.0),
        roughen_detail: num("roughenDetail", 0.5),
        roughen_seed: num("roughenSeed", 0.0),
        roughen_boil: num("roughenBoil", 0.0),
        roughen_style: match text("roughenStyle") {
            "torn" => RoughenStyle::Torn,
            "brush" => RoughenStyle::Brush,
            _ => RoughenStyle::Teeth,
        },
        roughen_angle: num("roughenAngle", 0.0),
    };
    if !config.has_any() {
        return None;
    }
    // The middle of the boil step the render tree stamped, so modify_contours picks that step.
    let boil = config.roughen_boil.clamp(0.0, 30.0);
    let time = if boil > 0.0 {
        (num("roughenBoilStep", 0.0) + 0.5) / boil
    } else {
        0.0
    };
    Some((config, time))
}

/// The empty border, in scene pixels, around a layer that draws nothing outside its box.
pub(crate) const PLAIN_PAD: f32 = 2.0;

fn compute_layer_padding(node: &RenderNode, fonts: Option<&FontRegistry>) -> (f32, f32) {
    let mut pad_x = PLAIN_PAD;
    let mut pad_y = PLAIN_PAD;

    let max_sw = node
        .strokes
        .iter()
        .map(|s| s.width as f32)
        .fold(node.stroke_width as f32, f32::max);
    if max_sw > 0.0 {
        pad_x = pad_x.max(max_sw + 2.0);
        pad_y = pad_y.max(max_sw + 2.0);
    }
    if let Some(sh) = &node.shadow {
        let reach_x = sh.x.abs() as f32 + sh.blur as f32 * 2.5 + 2.0;
        let reach_y = sh.y.abs() as f32 + sh.blur as f32 * 2.5 + 2.0;
        pad_x = pad_x.max(reach_x);
        pad_y = pad_y.max(reach_y);
    }
    for sh in &node.shadows {
        let reach_x = sh.x.abs() as f32 + sh.blur as f32 * 2.5 + 2.0;
        let reach_y = sh.y.abs() as f32 + sh.blur as f32 * 2.5 + 2.0;
        pad_x = pad_x.max(reach_x);
        pad_y = pad_y.max(reach_y);
    }
    let (mut pad_x, mut pad_y) = (pad_x.min(160.0), pad_y.min(160.0));
    // A modified outline can reach past the layer's box.
    if let Some((config, _)) = modifier_config(node) {
        let reach = (modifier_reach(&config) as f32 + 2.0).min(2000.0);
        pad_x = pad_x.max(reach);
        pad_y = pad_y.max(reach);
    }
    // Per-unit kinetic text can move, blur, or stroke outside the resting box (for example when
    // reveal keeps the resting layer box). Expand padding to cover every visible unit's overhang.
    if let RenderNodeKind::Text(text_data) = &node.kind
        && !text_data.units.is_empty()
    {
        let local_w = node.transform.width.max(1.0);
        let local_h = node.transform.height.max(1.0);
        for unit in &text_data.units {
            if !unit.visible || unit.opacity <= 0.0005 {
                continue;
            }
            let unit_margin = unit.blur * 2.5
                + unit
                    .strokes
                    .iter()
                    .map(|s| s.width)
                    .fold(unit.stroke_width, f64::max)
                + 2.0;
            let [a, b, c, d, e, f] = unit.local_matrix.0;
            for g in &unit.glyphs {
                if g.hidden {
                    continue;
                }
                let x0 = g.x + g.bounds.x - unit_margin;
                let y0 = g.y + g.bounds.y - unit_margin;
                let x1 = g.x + g.bounds.x + g.bounds.width.max(g.advance) + unit_margin;
                let y1 = g.y + g.bounds.y + g.bounds.height + unit_margin;
                for (gx, gy) in [(x0, y0), (x1, y0), (x1, y1), (x0, y1)] {
                    let px = a * gx + c * gy + e;
                    let py = b * gx + d * gy + f;
                    if px < 0.0 {
                        pad_x = pad_x.max((-px) as f32);
                    } else if px > local_w {
                        pad_x = pad_x.max((px - local_w) as f32);
                    }
                    if py < 0.0 {
                        pad_y = pad_y.max((-py) as f32);
                    } else if py > local_h {
                        pad_y = pad_y.max((py - local_h) as f32);
                    }
                }
            }
        }
        pad_x = pad_x.min(MOST_TEXT_PAD);
        pad_y = pad_y.min(MOST_TEXT_PAD);
    }
    // Letters reach past their box when lines are set tight, a font is tall or a path bends them.
    if let RenderNodeKind::Text(text_data) = &node.kind
        && text_data.units.is_empty()
    {
        let local_w = node.transform.width.max(1.0);
        let local_h = node.transform.height.max(1.0);
        if let Some(shaped) = text_layout(text_data, node, fonts) {
            let stroke_margin = node
                .strokes
                .iter()
                .map(|s| s.width)
                .fold(node.stroke_width, f64::max)
                + 2.0;
            for line in &shaped.lines {
                for g in &line.glyphs {
                    if g.hidden {
                        continue;
                    }
                    let placed = kino_text::outline::place_glyph_outline(g);
                    if let Some(ink) = placed.ink_box {
                        let x0 = line.x + ink.x - stroke_margin;
                        let y0 = line.y + ink.y - stroke_margin;
                        let x1 = line.x + ink.x + ink.width + stroke_margin;
                        let y1 = line.y + ink.y + ink.height + stroke_margin;
                        if x0 < 0.0 {
                            pad_x = pad_x.max((-x0) as f32);
                        }
                        if x1 > local_w {
                            pad_x = pad_x.max((x1 - local_w) as f32);
                        }
                        if y0 < 0.0 {
                            pad_y = pad_y.max((-y0) as f32);
                        }
                        if y1 > local_h {
                            pad_y = pad_y.max((y1 - local_h) as f32);
                        }
                    }
                }
            }
        } else {
            let bend = (text_data.text_path.as_ref())
                .map_or(0.0, |path| path.amplitude.abs() + text_data.font_size * 1.5);
            let reach = (bend + text_data.font_size * 0.5) as f32;
            pad_x = pad_x.max(reach);
            pad_y = pad_y.max(reach);
        }
        pad_x = pad_x.min(MOST_TEXT_PAD);
        pad_y = pad_y.min(MOST_TEXT_PAD);
    }
    (pad_x, pad_y)
}

/// The most that letters reach past their box.
const MOST_TEXT_PAD: f32 = 1200.0;

/// The box around everything the layer's texture can hold (its own pixels: left, top, width,
/// height). Letters are not measured for it, so theirs is as wide as can be.
pub(crate) fn reach_of(node: &RenderNode, raster_scale: f32) -> [f64; 4] {
    let letters = matches!(&node.kind, RenderNodeKind::Text(text) if text.units.is_empty());
    let (pad_x, pad_y) = if letters {
        (MOST_TEXT_PAD, MOST_TEXT_PAD)
    } else {
        compute_layer_padding(node, None)
    };
    let width = node.transform.width.max(1.0) as f32 + 2.0 * pad_x;
    let height = node.transform.height.max(1.0) as f32 + 2.0 * pad_y;
    // The texture ends on a whole pixel.
    let scale = raster_scale
        .clamp(0.1, 4.0)
        .min(most_texture_dim(raster_scale) as f32 / width.max(height));
    let more = 1.0 / scale;
    [-pad_x, -pad_y, width + more, height + more].map(f64::from)
}

/// The longest side of a layer's texture. Only a layer that a program goes close to is drawn at
/// more than twice the canvas's own detail.
fn most_texture_dim(raster_scale: f32) -> u32 {
    if raster_scale > 2.0 {
        MAX_LAYER_TEXTURE_DIM * 3 / 2
    } else {
        MAX_LAYER_TEXTURE_DIM
    }
}

/// The empty edge around a layer's box (in its own units) and the pixels per unit it is drawn at.
pub(crate) fn raster_grid(
    node: &RenderNode,
    raster_scale: f32,
    fonts: Option<&FontRegistry>,
) -> (f32, f32, f32) {
    let (pad_x, pad_y) = compute_layer_padding(node, fonts);
    let total_w = node.transform.width.max(1.0) as f32 + 2.0 * pad_x;
    let total_h = node.transform.height.max(1.0) as f32 + 2.0 * pad_y;
    let most = most_texture_dim(raster_scale) as f32;
    let scale = raster_scale
        .clamp(0.1, 4.0)
        .min(most / total_w.max(1.0))
        .min(most / total_h.max(1.0));
    (pad_x, pad_y, scale)
}

fn rasterize_node(
    node: &RenderNode,
    raster_scale: f32,
    fonts: Option<&FontRegistry>,
    external: Option<ExternalRgbaFrame>,
) -> Result<RasterizedLayer, RenderError> {
    let local_w = node.transform.width.max(1.0) as f32;
    let local_h = node.transform.height.max(1.0) as f32;
    let (pad_x, pad_y, scale) = raster_grid(node, raster_scale, fonts);
    let total_w = local_w + 2.0 * pad_x;
    let total_h = local_h + 2.0 * pad_y;
    let most = most_texture_dim(raster_scale) as f32;
    let px_w = (total_w * scale).ceil().clamp(1.0, most) as u32;
    let px_h = (total_h * scale).ceil().clamp(1.0, most) as u32;

    // Fast path for external RGBA media without rounded clip or shadows.
    if let Some(ext) = external {
        let needs_mask = match &node.kind {
            RenderNodeKind::Image {
                radius,
                corner_radii,
            }
            | RenderNodeKind::Video {
                radius,
                corner_radii,
            } => *radius > 0.0 || corner_radii.is_some(),
            _ => false,
        };
        if !needs_mask
            && node.shadow.is_none()
            && node.shadows.is_empty()
            && node.stroke_width <= 0.0
        {
            return Ok(RasterizedLayer {
                width: ext.width,
                height: ext.height,
                rgba: Arc::unwrap_or_clone(ext.rgba),
                pad_x: 0.0,
                pad_y: 0.0,
                scale: ext.width as f32 / local_w,
                premultiplied: ext.premultiplied,
            });
        }
        return rasterize_media_with_decorations(node, ext, px_w, px_h, pad_x, pad_y, scale);
    }

    let mut content = Pixmap::new(px_w, px_h)
        .ok_or_else(|| RenderError::Render(format!("allocate {px_w}x{px_h} layer pixmap")))?;
    let xf = Transform::from_scale(scale, scale).post_translate(pad_x * scale, pad_y * scale);

    match &node.kind {
        RenderNodeKind::Rectangle {
            radius,
            corner_radii,
        } => {
            if let Ok(contours) = rectangle_contours(&RectangleSpec {
                width: node.transform.width,
                height: node.transform.height,
                radius: *radius,
                corner_radii: *corner_radii,
            }) {
                draw_contours_layer(
                    &mut content,
                    &contours,
                    node,
                    SkFillRule::Winding,
                    xf,
                    local_w,
                    local_h,
                );
            }
        }
        RenderNodeKind::Ellipse {
            donut,
            sweep,
            start_angle,
        } => {
            if let Ok(contours) = ellipse_contours(&EllipseSpec {
                width: node.transform.width,
                height: node.transform.height,
                donut: *donut,
                sweep: *sweep,
                start_angle: *start_angle,
            }) {
                draw_contours_layer(
                    &mut content,
                    &contours,
                    node,
                    SkFillRule::EvenOdd,
                    xf,
                    local_w,
                    local_h,
                );
            }
        }
        RenderNodeKind::Star {
            spikes,
            star_thickness,
        } => {
            if let Ok(contours) = star_contours(&StarSpec {
                width: node.transform.width,
                height: node.transform.height,
                spikes: *spikes,
                star_thickness: *star_thickness,
            }) {
                draw_contours_layer(
                    &mut content,
                    &contours,
                    node,
                    SkFillRule::Winding,
                    xf,
                    local_w,
                    local_h,
                );
            }
        }
        RenderNodeKind::Path { d, fill_rule } => {
            if let Ok(contours) = parse_path(d) {
                let sk_rule = match fill_rule {
                    FillRule::Evenodd => SkFillRule::EvenOdd,
                    FillRule::Nonzero => SkFillRule::Winding,
                };
                draw_contours_layer(&mut content, &contours, node, sk_rule, xf, local_w, local_h);
            }
        }
        RenderNodeKind::Group {
            radius,
            corner_radii,
            ..
        } => {
            if (node.fill_enabled || node.stroke_width > 0.0 || !node.strokes.is_empty())
                && let Ok(contours) = rectangle_contours(&RectangleSpec {
                    width: node.transform.width,
                    height: node.transform.height,
                    radius: *radius,
                    corner_radii: *corner_radii,
                })
            {
                draw_contours_layer(
                    &mut content,
                    &contours,
                    node,
                    SkFillRule::Winding,
                    xf,
                    local_w,
                    local_h,
                );
            }
        }
        RenderNodeKind::Text(text_data) => {
            draw_text_layer(
                &mut content,
                text_data,
                node,
                fonts,
                xf,
                scale,
                local_w,
                local_h,
            );
        }
        RenderNodeKind::Image {
            radius,
            corner_radii,
        }
        | RenderNodeKind::Video {
            radius,
            corner_radii,
        } => {
            // If no external media bytes are attached, draw a subtle placeholder frame if filled.
            if node.fill_enabled
                && let Ok(contours) = rectangle_contours(&RectangleSpec {
                    width: node.transform.width,
                    height: node.transform.height,
                    radius: *radius,
                    corner_radii: *corner_radii,
                })
            {
                draw_contours_layer(
                    &mut content,
                    &contours,
                    node,
                    SkFillRule::Winding,
                    xf,
                    local_w,
                    local_h,
                );
            }
        }
        RenderNodeKind::Script { .. } | RenderNodeKind::Audio | RenderNodeKind::Component => {}
    }

    // Apply single & stacked drop shadows behind the rasterized content.
    let final_pixmap = apply_drop_shadows(content, node, scale);

    Ok(RasterizedLayer {
        width: px_w,
        height: px_h,
        rgba: final_pixmap.take(),
        pad_x,
        pad_y,
        scale,
        premultiplied: true,
    })
}

fn rasterize_media_with_decorations(
    node: &RenderNode,
    ext: ExternalRgbaFrame,
    px_w: u32,
    px_h: u32,
    pad_x: f32,
    pad_y: f32,
    scale: f32,
) -> Result<RasterizedLayer, RenderError> {
    let mut canvas = Pixmap::new(px_w, px_h)
        .ok_or_else(|| RenderError::Render("allocate decorated media pixmap".to_string()))?;
    let local_w = node.transform.width.max(1.0) as f32;
    let local_h = node.transform.height.max(1.0) as f32;

    // Build source pixmap (premultiplied).
    let mut src_bytes = Arc::unwrap_or_clone(ext.rgba);
    if !ext.premultiplied {
        for px in src_bytes.as_chunks_mut::<4>().0 {
            let a = px[3] as u16;
            px[0] = ((px[0] as u16 * a + 127) / 255) as u8;
            px[1] = ((px[1] as u16 * a + 127) / 255) as u8;
            px[2] = ((px[2] as u16 * a + 127) / 255) as u8;
        }
    }
    if let Some(src_pm) = tiny_skia::IntSize::from_wh(ext.width, ext.height)
        .and_then(|sz| Pixmap::from_vec(src_bytes, sz))
    {
        let sx = (local_w * scale) / ext.width.max(1) as f32;
        let sy = (local_h * scale) / ext.height.max(1) as f32;
        let img_xf = Transform::from_scale(sx, sy).post_translate(pad_x * scale, pad_y * scale);
        let mask = match &node.kind {
            RenderNodeKind::Image {
                radius,
                corner_radii,
            }
            | RenderNodeKind::Video {
                radius,
                corner_radii,
            } if *radius > 0.0 || corner_radii.is_some() => rectangle_contours(&RectangleSpec {
                width: node.transform.width,
                height: node.transform.height,
                radius: *radius,
                corner_radii: *corner_radii,
            })
            .ok()
            .and_then(|contours| {
                let xf = Transform::from_scale(scale, scale)
                    .post_translate(pad_x * scale, pad_y * scale);
                contours_to_skia_path(&contours).and_then(|path| {
                    let mut m = Mask::new(px_w, px_h)?;
                    m.fill_path(&path, SkFillRule::Winding, true, xf);
                    Some(m)
                })
            }),
            _ => None,
        };
        canvas.draw_pixmap(
            0,
            0,
            src_pm.as_ref(),
            &tiny_skia::PixmapPaint::default(),
            img_xf,
            mask.as_ref(),
        );
    }

    let final_pixmap = apply_drop_shadows(canvas, node, scale);
    Ok(RasterizedLayer {
        width: px_w,
        height: px_h,
        rgba: final_pixmap.take(),
        pad_x,
        pad_y,
        scale,
        premultiplied: true,
    })
}

fn contours_to_skia_path(contours: &[Contour]) -> Option<tiny_skia::Path> {
    let mut pb = PathBuilder::new();
    for contour in contours {
        pb.move_to(contour.start[0] as f32, contour.start[1] as f32);
        for seg in &contour.segments {
            pb.cubic_to(
                seg.c1[0] as f32,
                seg.c1[1] as f32,
                seg.c2[0] as f32,
                seg.c2[1] as f32,
                seg.end[0] as f32,
                seg.end[1] as f32,
            );
        }
        if contour.closed {
            pb.close();
        }
    }
    pb.finish()
}

fn parse_skia_color(css: &str, extra_alpha: f32) -> Color {
    if let Some(rgba) = parse_css_color(css) {
        Color::from_rgba(
            f32::from(rgba.r) / 255.0,
            f32::from(rgba.g) / 255.0,
            f32::from(rgba.b) / 255.0,
            (f32::from(rgba.a) / 255.0 * extra_alpha).clamp(0.0, 1.0),
        )
        .unwrap_or(Color::WHITE)
    } else {
        Color::from_rgba(1.0, 1.0, 1.0, extra_alpha.clamp(0.0, 1.0)).unwrap_or(Color::WHITE)
    }
}

fn paint_to_skia<'a>(paint: &Paint, w: f32, h: f32, alpha: f32) -> SkPaint<'a> {
    let mut sk = SkPaint {
        anti_alias: true,
        ..SkPaint::default()
    };
    match paint {
        Paint::Solid(css) => {
            sk.set_color(parse_skia_color(css, alpha));
        }
        Paint::Gradient(grad) => {
            if let Some(shader) = gradient_to_shader(grad, w, h, alpha) {
                sk.shader = shader;
            } else {
                let fallback = grad.stops.first().map_or("#ffffff", |s| s.color.as_str());
                sk.set_color(parse_skia_color(fallback, alpha));
            }
        }
    }
    sk
}

fn gradient_to_shader<'a>(
    grad: &Gradient,
    w: f32,
    h: f32,
    alpha: f32,
) -> Option<tiny_skia::Shader<'a>> {
    if grad.stops.is_empty() {
        return None;
    }
    let stops: Vec<SkStop> = grad
        .stops
        .iter()
        .map(|s| {
            SkStop::new(
                s.offset.clamp(0.0, 1.0) as f32,
                parse_skia_color(&s.color, alpha),
            )
        })
        .collect();
    match grad.kind {
        GradientType::Linear | GradientType::Conic => {
            let rad = (grad.angle as f32).to_radians();
            let cos = if rad.cos().abs() < 1e-6 {
                0.0
            } else {
                rad.cos()
            };
            let sin = if rad.sin().abs() < 1e-6 {
                0.0
            } else {
                rad.sin()
            };
            let dist_x = if cos == 0.0 {
                f32::INFINITY
            } else {
                (w / (2.0 * cos)).abs()
            };
            let dist_y = if sin == 0.0 {
                f32::INFINITY
            } else {
                (h / (2.0 * sin)).abs()
            };
            let distance = dist_x.min(dist_y).max(0.5);
            let cx = w * 0.5;
            let cy = h * 0.5;
            let start = SkPoint::from_xy(cx - cos * distance, cy - sin * distance);
            let end = SkPoint::from_xy(cx + cos * distance, cy + sin * distance);
            LinearGradient::new(start, end, stops, SpreadMode::Pad, Transform::identity())
        }
        GradientType::Radial => {
            let center = SkPoint::from_xy(w * 0.5, h * 0.5);
            let radius = (w.max(h) * 0.5).max(1.0);
            RadialGradient::new(
                center,
                0.0,
                center,
                radius,
                stops,
                SpreadMode::Pad,
                Transform::identity(),
            )
        }
    }
}

fn draw_contours_layer(
    pixmap: &mut Pixmap,
    contours: &[Contour],
    node: &RenderNode,
    fill_rule: SkFillRule,
    xf: Transform,
    w: f32,
    h: f32,
) {
    let modified =
        modifier_config(node).map(|(config, time)| modify_contours(contours, &config, time));
    let contours = modified.as_deref().unwrap_or(contours);
    let Some(path) = contours_to_skia_path(contours) else {
        return;
    };

    if node.fill_enabled {
        let fill_paint = paint_to_skia(&node.fill, w, h, 1.0);
        pixmap.fill_path(&path, &fill_paint, fill_rule, xf, None);
    }

    // Read optional dash/trim from `node.extra`.
    let dash_arr: Option<Vec<f32>> = node
        .extra
        .get("dash")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_f64().map(|n| n as f32))
                .filter(|&n| n > 0.0)
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty());
    let dash_offset = node
        .extra
        .get("dashOffset")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0) as f32;

    // Optional trim paths (`strokeStart`, `strokeEnd`, `strokeOffset`) via `kino_geom::stroke_trim`.
    let s_start = node
        .extra
        .get("strokeStart")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let s_end = node
        .extra
        .get("strokeEnd")
        .and_then(|v| v.as_f64())
        .unwrap_or(1.0);
    let s_off = node
        .extra
        .get("strokeOffset")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let trimmed_dash = if (s_start - 0.0).abs() > 1e-4 || (s_end - 1.0).abs() > 1e-4 {
        let total_len: f64 = kino_geom::path::serialize_path(contours)
            .ok()
            .and_then(|d| kino_geom::path::contour_lengths(&d).ok())
            .map(|lens| lens.iter().map(|c| c.length).sum())
            .unwrap_or(0.0);
        if total_len > 1e-3 {
            let trim = kino_geom::path::StrokeTrim {
                start: s_start,
                end: s_end,
                offset: s_off,
                dash: Vec::new(),
                dash_offset: 0.0,
            };
            kino_geom::path::trim_dash(total_len, &trim).and_then(|res| {
                if !res.array.is_empty() {
                    Some((
                        res.array.into_iter().map(|v| v as f32).collect::<Vec<_>>(),
                        res.offset as f32,
                    ))
                } else {
                    None
                }
            })
        } else {
            None
        }
    } else {
        None
    };

    if node.stroke_width > 0.0 {
        let stroke_paint = paint_to_skia(&node.stroke, w, h, 1.0);
        let dash = trimmed_dash
            .as_ref()
            .and_then(|(arr, off)| StrokeDash::new(arr.clone(), *off))
            .or_else(|| {
                dash_arr
                    .as_ref()
                    .and_then(|arr| StrokeDash::new(arr.clone(), dash_offset))
            });
        draw_aligned_stroke(
            pixmap,
            &path,
            &stroke_paint,
            node.stroke_width as f32,
            node.stroke_align,
            LineCap::Butt,
            LineJoin::Miter,
            dash,
            fill_rule,
            xf,
        );
    }

    for spec in &node.strokes {
        if spec.width <= 0.0 {
            continue;
        }
        let alpha = spec.opacity.unwrap_or(1.0) as f32;
        let paint = paint_to_skia(&Paint::Solid(spec.color.clone()), w, h, alpha);
        let cap = match spec.cap.unwrap_or(StrokeCap::Butt) {
            StrokeCap::Butt => LineCap::Butt,
            StrokeCap::Round => LineCap::Round,
            StrokeCap::Square => LineCap::Square,
        };
        let join = match spec.join.unwrap_or(StrokeJoin::Miter) {
            StrokeJoin::Miter => LineJoin::Miter,
            StrokeJoin::Round => LineJoin::Round,
            StrokeJoin::Bevel => LineJoin::Bevel,
        };
        let dash = spec.dash.as_ref().and_then(|d| {
            let vals: Vec<f32> = d.iter().map(|&x| x as f32).filter(|&x| x > 0.0).collect();
            if vals.is_empty() {
                None
            } else {
                StrokeDash::new(vals, 0.0)
            }
        });
        draw_aligned_stroke(
            pixmap,
            &path,
            &paint,
            spec.width as f32,
            spec.align.unwrap_or(StrokeAlign::Center),
            cap,
            join,
            dash,
            fill_rule,
            xf,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_aligned_stroke(
    pixmap: &mut Pixmap,
    path: &tiny_skia::Path,
    paint: &SkPaint<'_>,
    width: f32,
    align: StrokeAlign,
    cap: LineCap,
    join: LineJoin,
    dash: Option<StrokeDash>,
    fill_rule: SkFillRule,
    xf: Transform,
) {
    match align {
        StrokeAlign::Center => {
            let stroke = Stroke {
                width,
                line_cap: cap,
                line_join: join,
                dash,
                ..Stroke::default()
            };
            pixmap.stroke_path(path, paint, &stroke, xf, None);
        }
        StrokeAlign::Inside => {
            let mut mask = match Mask::new(pixmap.width(), pixmap.height()) {
                Some(m) => m,
                None => return,
            };
            mask.fill_path(path, fill_rule, true, xf);
            let stroke = Stroke {
                width: width * 2.0,
                line_cap: cap,
                line_join: join,
                dash,
                ..Stroke::default()
            };
            pixmap.stroke_path(path, paint, &stroke, xf, Some(&mask));
        }
        StrokeAlign::Outside => {
            let mut mask = match Mask::new(pixmap.width(), pixmap.height()) {
                Some(m) => m,
                None => return,
            };
            mask.fill_path(path, fill_rule, true, xf);
            mask.invert();
            let stroke = Stroke {
                width: width * 2.0,
                line_cap: cap,
                line_join: join,
                dash,
                ..Stroke::default()
            };
            pixmap.stroke_path(path, paint, &stroke, xf, Some(&mask));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_glyph_slice(
    pixmap: &mut Pixmap,
    glyphs: &[kino_text::ShapedGlyph],
    fill: &Paint,
    fill_enabled: bool,
    stroke: &Paint,
    stroke_width: f64,
    stroke_align: StrokeAlign,
    strokes: &[kino_schema::StrokeSpec],
    w: f32,
    h: f32,
    xf: Transform,
) {
    let base_fill = paint_to_skia(fill, w, h, 1.0);
    let stroke_paint = (stroke_width > 0.0).then(|| paint_to_skia(stroke, w, h, 1.0));
    let stroke_cfg = Stroke {
        width: stroke_width as f32,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };

    for glyph in glyphs {
        if glyph.hidden {
            continue;
        }
        // Handle OpenType color font payloads (bitmap PNG / SVG / COLR layers).
        if let Some(color_data) = &glyph.color {
            match color_data {
                ColorGlyphData::Bitmap {
                    png,
                    x,
                    y,
                    width,
                    height,
                    ..
                } => {
                    if let Ok(decoded) = decode_image_to_rgba(png)
                        && let Some(sz) = tiny_skia::IntSize::from_wh(decoded.width, decoded.height)
                        && let Some(pm) = Pixmap::from_vec(Arc::unwrap_or_clone(decoded.rgba), sz)
                    {
                        let gx = (glyph.x + *x) as f32;
                        let gy = (glyph.y + *y) as f32;
                        let sx = (*width as f32) / decoded.width.max(1) as f32;
                        let sy = (*height as f32) / decoded.height.max(1) as f32;
                        let g_xf = Transform::from_scale(sx, sy)
                            .post_translate(gx, gy)
                            .post_concat(xf);
                        pixmap.draw_pixmap(
                            0,
                            0,
                            pm.as_ref(),
                            &tiny_skia::PixmapPaint::default(),
                            g_xf,
                            None,
                        );
                    }
                    continue;
                }
                ColorGlyphData::Svg {
                    svg: svg_markup,
                    x,
                    y,
                    width,
                    height,
                    ..
                } => {
                    let rw = (*width as u32).clamp(16, 512);
                    let rh = (*height as u32).clamp(16, 512);
                    if let Ok(decoded) = rasterize_svg_markup(svg_markup, rw, rh)
                        && let Some(sz) = tiny_skia::IntSize::from_wh(decoded.width, decoded.height)
                        && let Some(pm) = Pixmap::from_vec(Arc::unwrap_or_clone(decoded.rgba), sz)
                    {
                        let gx = (glyph.x + *x) as f32;
                        let gy = (glyph.y + *y) as f32;
                        let sx = (*width as f32) / decoded.width.max(1) as f32;
                        let sy = (*height as f32) / decoded.height.max(1) as f32;
                        let g_xf = Transform::from_scale(sx, sy)
                            .post_translate(gx, gy)
                            .post_concat(xf);
                        pixmap.draw_pixmap(
                            0,
                            0,
                            pm.as_ref(),
                            &tiny_skia::PixmapPaint::default(),
                            g_xf,
                            None,
                        );
                    }
                    continue;
                }
                ColorGlyphData::Layers { .. } | ColorGlyphData::Unsupported { .. } => {
                    // Fall through to vector glyph outline below with fill override.
                }
            }
        }

        if glyph.outline.contours.is_empty() {
            continue;
        }
        let placed = kino_text::outline::place_glyph_outline(glyph);
        let mut pb = PathBuilder::new();
        for c in &placed.contours {
            pb.move_to(c.start[0] as f32, c.start[1] as f32);
            for seg in &c.segments {
                pb.cubic_to(
                    seg.c1[0] as f32,
                    seg.c1[1] as f32,
                    seg.c2[0] as f32,
                    seg.c2[1] as f32,
                    seg.end[0] as f32,
                    seg.end[1] as f32,
                );
            }
            if c.closed {
                pb.close();
            }
        }
        let Some(path) = pb.finish() else {
            continue;
        };
        let paint = if let Some(override_fill) = &glyph.fill {
            paint_to_skia(&Paint::Solid(override_fill.clone()), w, h, 1.0)
        } else {
            base_fill.clone()
        };
        if fill_enabled {
            pixmap.fill_path(&path, &paint, SkFillRule::Winding, xf, None);
        }
        if let Some(sp) = &stroke_paint {
            if stroke_align == StrokeAlign::Center {
                pixmap.stroke_path(&path, sp, &stroke_cfg, xf, None);
            } else {
                draw_aligned_stroke(
                    pixmap,
                    &path,
                    sp,
                    stroke_width as f32,
                    stroke_align,
                    LineCap::Butt,
                    LineJoin::Round,
                    None,
                    SkFillRule::Winding,
                    xf,
                );
            }
        }
        for spec in strokes {
            if spec.width <= 0.0 {
                continue;
            }
            let sp = paint_to_skia(
                &Paint::Solid(spec.color.clone()),
                w,
                h,
                spec.opacity.unwrap_or(1.0) as f32,
            );
            let cap = match spec.cap.unwrap_or(StrokeCap::Butt) {
                StrokeCap::Butt => LineCap::Butt,
                StrokeCap::Round => LineCap::Round,
                StrokeCap::Square => LineCap::Square,
            };
            let join = match spec.join.unwrap_or(StrokeJoin::Round) {
                StrokeJoin::Miter => LineJoin::Miter,
                StrokeJoin::Round => LineJoin::Round,
                StrokeJoin::Bevel => LineJoin::Bevel,
            };
            let dash = spec.dash.as_ref().and_then(|d| {
                let vals: Vec<f32> = d.iter().map(|&x| x as f32).filter(|&x| x > 0.0).collect();
                if vals.is_empty() {
                    None
                } else {
                    StrokeDash::new(vals, 0.0)
                }
            });
            draw_aligned_stroke(
                pixmap,
                &path,
                &sp,
                spec.width as f32,
                spec.align.unwrap_or(StrokeAlign::Center),
                cap,
                join,
                dash,
                SkFillRule::Winding,
                xf,
            );
        }
    }
}

fn build_unit_clip_mask(
    clip_polygons: &[[[f64; 2]; 4]],
    xf: Transform,
    ox: f32,
    oy: f32,
    w: u32,
    h: u32,
) -> Option<Mask> {
    if clip_polygons.is_empty() || w == 0 || h == 0 {
        return None;
    }
    let shifted = xf.post_translate(-ox, -oy);
    let mut combined: Option<Mask> = None;
    for poly in clip_polygons {
        let mut pb = PathBuilder::new();
        pb.move_to(poly[0][0] as f32, poly[0][1] as f32);
        pb.line_to(poly[1][0] as f32, poly[1][1] as f32);
        pb.line_to(poly[2][0] as f32, poly[2][1] as f32);
        pb.line_to(poly[3][0] as f32, poly[3][1] as f32);
        pb.close();
        let Some(path) = pb.finish() else {
            continue;
        };
        let mut m = Mask::new(w, h)?;
        m.fill_path(&path, SkFillRule::Winding, true, shifted);
        match &mut combined {
            None => combined = Some(m),
            Some(acc) => {
                for (a, b) in acc.data_mut().iter_mut().zip(m.data().iter()) {
                    *a = ((*a as u16 * *b as u16 + 127) / 255) as u8;
                }
            }
        }
    }
    combined
}

pub(crate) fn draw_text_units(
    pixmap: &mut Pixmap,
    units: &[kino_anim::RenderTextUnit],
    xf: Transform,
    scale: f32,
) {
    let pm_w = pixmap.width();
    let pm_h = pixmap.height();

    for unit in units {
        if !unit.visible || unit.opacity <= 0.0005 || unit.glyphs.is_empty() {
            continue;
        }
        let [a, b, c, d, e, f] = unit.local_matrix.0;
        let unit_xf =
            Transform::from_row(a as f32, b as f32, c as f32, d as f32, e as f32, f as f32)
                .post_concat(xf);
        let uw = unit.width.max(1.0) as f32;
        let uh = unit.height.max(1.0) as f32;

        let needs_iso = unit.blur > 0.05 || unit.opacity < 0.999 || !unit.clip_polygons.is_empty();
        if !needs_iso {
            draw_glyph_slice(
                pixmap,
                &unit.glyphs,
                &unit.fill,
                unit.fill_enabled,
                &unit.stroke,
                unit.stroke_width,
                unit.stroke_align,
                &unit.strokes,
                uw,
                uh,
                unit_xf,
            );
            continue;
        }

        // Compute tight sub-pixmap bounds in destination pixel space so per-unit blur, opacity,
        // and clip masks only allocate and blur the pixels this unit touches.
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for g in &unit.glyphs {
            if g.hidden {
                continue;
            }
            let x0 = (g.x + g.bounds.x) as f32;
            let y0 = (g.y + g.bounds.y) as f32;
            let x1 = (g.x + g.bounds.x + g.bounds.width.max(g.advance)) as f32;
            let y1 = (g.y + g.bounds.y + g.bounds.height) as f32;
            for (gx, gy) in [(x0, y0), (x1, y0), (x1, y1), (x0, y1)] {
                let mut pt = SkPoint::from_xy(gx, gy);
                unit_xf.map_point(&mut pt);
                if pt.x.is_finite() && pt.y.is_finite() {
                    min_x = min_x.min(pt.x);
                    min_y = min_y.min(pt.y);
                    max_x = max_x.max(pt.x);
                    max_y = max_y.max(pt.y);
                }
            }
        }
        if !min_x.is_finite() || !min_y.is_finite() {
            continue;
        }
        let max_sw = unit
            .strokes
            .iter()
            .map(|s| s.width as f32)
            .fold(unit.stroke_width as f32, f32::max);
        let margin = (unit.blur as f32 * scale * 2.5).ceil() + (max_sw * scale).ceil() + 4.0;
        let ox = (min_x - margin).floor().max(0.0) as u32;
        let oy = (min_y - margin).floor().max(0.0) as u32;
        let ex = (max_x + margin).ceil().min(pm_w as f32).max(0.0) as u32;
        let ey = (max_y + margin).ceil().min(pm_h as f32).max(0.0) as u32;
        if ex <= ox || ey <= oy {
            continue;
        }
        let sw = ex - ox;
        let sh = ey - oy;
        let Some(mut unit_pm) = Pixmap::new(sw, sh) else {
            continue;
        };
        let sub_xf = unit_xf.post_translate(-(ox as f32), -(oy as f32));
        draw_glyph_slice(
            &mut unit_pm,
            &unit.glyphs,
            &unit.fill,
            unit.fill_enabled,
            &unit.stroke,
            unit.stroke_width,
            unit.stroke_align,
            &unit.strokes,
            uw,
            uh,
            sub_xf,
        );
        if unit.blur > 0.05 {
            let radius = (unit.blur as f32 * scale * 0.5).round().clamp(1.0, 48.0) as usize;
            box_blur_pixmap_rgba(&mut unit_pm, radius);
            box_blur_pixmap_rgba(&mut unit_pm, radius);
        }
        let clip_mask = build_unit_clip_mask(&unit.clip_polygons, xf, ox as f32, oy as f32, sw, sh);
        if let Some(ref mask) = clip_mask {
            let mdata = mask.data();
            let udata = unit_pm.data_mut();
            for (i, &ma) in mdata.iter().enumerate() {
                if ma == 255 {
                    continue;
                }
                let off = i * 4;
                if ma == 0 {
                    udata[off] = 0;
                    udata[off + 1] = 0;
                    udata[off + 2] = 0;
                    udata[off + 3] = 0;
                } else {
                    let m = ma as u16;
                    udata[off] = ((udata[off] as u16 * m + 127) / 255) as u8;
                    udata[off + 1] = ((udata[off + 1] as u16 * m + 127) / 255) as u8;
                    udata[off + 2] = ((udata[off + 2] as u16 * m + 127) / 255) as u8;
                    udata[off + 3] = ((udata[off + 3] as u16 * m + 127) / 255) as u8;
                }
            }
        }
        let paint = tiny_skia::PixmapPaint {
            opacity: unit.opacity.clamp(0.0, 1.0) as f32,
            ..tiny_skia::PixmapPaint::default()
        };
        pixmap.draw_pixmap(
            ox as i32,
            oy as i32,
            unit_pm.as_ref(),
            &paint,
            Transform::identity(),
            None,
        );
    }
}

/// Where a text layer's glyphs sit: the layout it came with, or a new one.
pub(crate) fn text_layout<'a>(
    text_data: &'a kino_anim::RenderTextData,
    node: &RenderNode,
    fonts: Option<&FontRegistry>,
) -> Option<Cow<'a, ShapedText>> {
    if let Some(shaped) = &text_data.shaped {
        return Some(Cow::Borrowed(shaped));
    }
    let input = text_data
        .layout_input
        .clone()
        .unwrap_or_else(|| TextLayoutInput {
            text: text_data.text.clone(),
            font: FontSpec {
                family: text_data.font_family.clone(),
                source: (!text_data.font_source.is_empty()).then(|| text_data.font_source.clone()),
                weight: text_data.font_weight,
                ..Default::default()
            },
            font_size: text_data.font_size,
            width: node.transform.width,
            height: node.transform.height,
            letter_spacing: text_data.letter_spacing,
            line_height: Some(text_data.line_height),
            ..Default::default()
        });
    kino_text::layout_text_with_path(&input, text_data.text_path.as_ref(), fonts?)
        .ok()
        .map(Cow::Owned)
}

#[allow(clippy::too_many_arguments)]
fn draw_text_layer(
    pixmap: &mut Pixmap,
    text_data: &kino_anim::RenderTextData,
    node: &RenderNode,
    fonts: Option<&FontRegistry>,
    xf: Transform,
    scale: f32,
    w: f32,
    h: f32,
) {
    if !text_data.units.is_empty() {
        draw_text_units(pixmap, &text_data.units, xf, scale);
        return;
    }

    let Some(shaped) = text_layout(text_data, node, fonts) else {
        return;
    };

    for line in &shaped.lines {
        let line_xf = Transform::from_translate(line.x as f32, line.y as f32).post_concat(xf);
        draw_glyph_slice(
            pixmap,
            &line.glyphs,
            &node.fill,
            node.fill_enabled,
            &node.stroke,
            node.stroke_width,
            node.stroke_align,
            &node.strokes,
            w,
            h,
            line_xf,
        );
    }
}

/// Renders drop shadows behind `content` using fast separable box blur approximation on alpha.
fn apply_drop_shadows(content: Pixmap, node: &RenderNode, scale: f32) -> Pixmap {
    let Some(mut out) = drop_shadows(&content, node, scale) else {
        return content;
    };
    // Composite sharp content over shadows (premultiplied source-over).
    out.draw_pixmap(
        0,
        0,
        content.as_ref(),
        &tiny_skia::PixmapPaint::default(),
        Transform::identity(),
        None,
    );
    out
}

/// Only the shadows `content` casts, or nothing when the layer has none.
pub(crate) fn drop_shadows(content: &Pixmap, node: &RenderNode, scale: f32) -> Option<Pixmap> {
    let mut shadow_specs: Vec<(String, f32, f32, f32, f32)> = Vec::new();
    if let Some(sh) = &node.shadow {
        shadow_specs.push((
            sh.color.clone(),
            sh.x as f32 * scale,
            sh.y as f32 * scale,
            (sh.blur as f32 * scale).max(0.0),
            1.0,
        ));
    }
    for sh in &node.shadows {
        shadow_specs.push((
            sh.color.clone(),
            sh.x as f32 * scale,
            sh.y as f32 * scale,
            (sh.blur as f32 * scale).max(0.0),
            sh.opacity.unwrap_or(1.0) as f32,
        ));
    }
    if shadow_specs.is_empty() {
        return None;
    }

    let w = content.width() as usize;
    let h = content.height() as usize;
    let src = content.data();
    let mut alpha_buf = vec![0.0_f32; w * h];
    for i in 0..(w * h) {
        alpha_buf[i] = src[i * 4 + 3] as f32 / 255.0;
    }

    let mut out = Pixmap::new(content.width(), content.height())?;
    let out_data = out.data_mut();

    for (color_str, dx, dy, blur, opacity) in shadow_specs {
        let col = parse_skia_color(&color_str, opacity);
        let sr = col.red();
        let sg = col.green();
        let sb = col.blue();
        let sa = col.alpha();
        if sa <= 0.001 {
            continue;
        }
        let mut blurred = alpha_buf.clone();
        if blur >= 0.5 {
            let radius = (blur * 0.5).round().clamp(1.0, 48.0) as usize;
            box_blur_alpha(&mut blurred, w, h, radius);
            box_blur_alpha(&mut blurred, w, h, radius);
        }
        let ox = dx.round() as isize;
        let oy = dy.round() as isize;
        for y in 0..h {
            let sy = y as isize - oy;
            if sy < 0 || sy >= h as isize {
                continue;
            }
            for x in 0..w {
                let sx = x as isize - ox;
                if sx < 0 || sx >= w as isize {
                    continue;
                }
                let a = blurred[sy as usize * w + sx as usize] * sa;
                if a <= 0.001 {
                    continue;
                }
                let idx = (y * w + x) * 4;
                let da = out_data[idx + 3] as f32 / 255.0;
                let inv = 1.0 - a;
                let nr = (sr * a + (out_data[idx] as f32 / 255.0) * inv).clamp(0.0, 1.0);
                let ng = (sg * a + (out_data[idx + 1] as f32 / 255.0) * inv).clamp(0.0, 1.0);
                let nb = (sb * a + (out_data[idx + 2] as f32 / 255.0) * inv).clamp(0.0, 1.0);
                let na = (a + da * inv).clamp(0.0, 1.0);
                out_data[idx] = (nr * 255.0).round() as u8;
                out_data[idx + 1] = (ng * 255.0).round() as u8;
                out_data[idx + 2] = (nb * 255.0).round() as u8;
                out_data[idx + 3] = (na * 255.0).round() as u8;
            }
        }
    }

    Some(out)
}

fn box_blur_alpha(buf: &mut [f32], w: usize, h: usize, radius: usize) {
    if radius == 0 || w == 0 || h == 0 {
        return;
    }
    let mut tmp = vec![0.0_f32; w * h];
    let diam = (2 * radius + 1) as f32;
    // Horizontal pass
    for y in 0..h {
        let row = y * w;
        let mut acc = 0.0_f32;
        for dx in -(radius as isize)..=(radius as isize) {
            let sx = dx.clamp(0, (w - 1) as isize) as usize;
            acc += buf[row + sx];
        }
        for x in 0..w {
            tmp[row + x] = acc / diam;
            let remove = (x as isize - radius as isize).clamp(0, (w - 1) as isize) as usize;
            let add = (x as isize + radius as isize + 1).clamp(0, (w - 1) as isize) as usize;
            acc += buf[row + add] - buf[row + remove];
        }
    }
    // Vertical pass
    for x in 0..w {
        let mut acc = 0.0_f32;
        for dy in -(radius as isize)..=(radius as isize) {
            let sy = dy.clamp(0, (h - 1) as isize) as usize;
            acc += tmp[sy * w + x];
        }
        for y in 0..h {
            buf[y * w + x] = acc / diam;
            let remove = (y as isize - radius as isize).clamp(0, (h - 1) as isize) as usize;
            let add = (y as isize + radius as isize + 1).clamp(0, (h - 1) as isize) as usize;
            acc += tmp[add * w + x] - tmp[remove * w + x];
        }
    }
}

fn box_blur_pixmap_rgba(pixmap: &mut Pixmap, radius: usize) {
    let w = pixmap.width() as usize;
    let h = pixmap.height() as usize;
    if radius == 0 || w == 0 || h == 0 {
        return;
    }
    let data = pixmap.data_mut();
    let mut tmp = vec![0.0_f32; w * h * 4];
    let diam = (2 * radius + 1) as f32;
    // Horizontal pass
    for y in 0..h {
        let mut acc = [0.0_f32; 4];
        for dx in -(radius as isize)..=(radius as isize) {
            let sx = dx.clamp(0, (w - 1) as isize) as usize;
            let off = (y * w + sx) * 4;
            for c in 0..4 {
                acc[c] += data[off + c] as f32;
            }
        }
        for x in 0..w {
            let dst = (y * w + x) * 4;
            for c in 0..4 {
                tmp[dst + c] = acc[c] / diam;
            }
            let rem = (x as isize - radius as isize).clamp(0, (w - 1) as isize) as usize;
            let add = (x as isize + radius as isize + 1).clamp(0, (w - 1) as isize) as usize;
            let roff = (y * w + rem) * 4;
            let aoff = (y * w + add) * 4;
            for c in 0..4 {
                acc[c] += data[aoff + c] as f32 - data[roff + c] as f32;
            }
        }
    }
    // Vertical pass
    for x in 0..w {
        let mut acc = [0.0_f32; 4];
        for dy in -(radius as isize)..=(radius as isize) {
            let sy = dy.clamp(0, (h - 1) as isize) as usize;
            let off = (sy * w + x) * 4;
            for c in 0..4 {
                acc[c] += tmp[off + c];
            }
        }
        for y in 0..h {
            let dst = (y * w + x) * 4;
            for c in 0..4 {
                data[dst + c] = (acc[c] / diam).round().clamp(0.0, 255.0) as u8;
            }
            let rem = (y as isize - radius as isize).clamp(0, (h - 1) as isize) as usize;
            let add = (y as isize + radius as isize + 1).clamp(0, (h - 1) as isize) as usize;
            let roff = (rem * w + x) * 4;
            let aoff = (add * w + x) * 4;
            for c in 0..4 {
                acc[c] += tmp[aoff + c] - tmp[roff + c];
            }
        }
    }
}

/// Ensures `MaskType` stays referenced when callers create alpha masks.
pub fn create_alpha_mask(width: u32, height: u32) -> Option<Mask> {
    let mut m = Mask::new(width, height)?;
    let _ = MaskType::Alpha;
    m.clear();
    Some(m)
}
