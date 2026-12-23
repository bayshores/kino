//! High-performance Metal/wgpu frame compositor for `kino-render-gpu`.
//!
//! Evaluates `kino_anim::build_render_tree`, rasterizes & caches vector/text/media layers via
//! `RasterCache`, composites all blend modes, masks, 4x4 perspective tilts, reveals, clips,
//! `backgroundBlur`, `glass`, all 68 effects + 7 presets, 3D LUTs, scene finish/dither/letterbox,
//! multi-sample shutter blur, and zero-copy macOS NV12 IOSurface output.

use std::cell::OnceCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::time::{Duration, Instant};

use bytemuck::Pod;
use kino_anim::{
    EffectKind, EvaluatedEffect, ReadyScene, RenderCamera, RenderMediaState, RenderNode,
    RenderNodeKind, RenderTree, RenderTreeOptions,
};
use kino_geom::camera::{
    CameraState, camera_blur_at, camera_focal_distance, camera_point_depth, camera_view_projection,
};
use kino_geom::matrix::{Affine2D, Point};
use kino_geom::modifiers::{RepeaterConfig, RepeaterResult, repeater_of};
use kino_geom::tilt::{Mat4, tilt_matrix4_around_pivot};
use kino_schema::{
    ColorSpace, DepthCutSpec, Document, GradientType, LayerMaterialKind, LayerMaterialSpec,
    LayerType, MaskMode, Paint, ProceduralBackdropPreset, ProceduralBackdropSpec,
};
use kino_text::FontRegistry;

use crate::RenderError;
use crate::effects_gpu::{EffectAuxPlan, EffectUniforms, compile_effect};
use crate::ffmpeg_pipe::{FrameRenderer, RgbaFrameBuffer};
use crate::gpu_context::{
    AccumUniforms, BgUniforms, BloomUniforms, BlurUniforms, DepthCutUniforms, FinishUniforms,
    GlassUniforms, GpuContext, LayerUniforms, MaskUniforms, MaterialUniforms, ProceduralUniforms,
    RenderTarget, StagingReadback,
};
use crate::lut::LutCache;
use crate::program_gpu::{Cards, ProgramStore, ProgramTime, World};
use crate::raster_cache::{
    DEFAULT_CACHE_MAX_BYTES, DEFAULT_CACHE_MAX_ENTRIES, ExternalDepthFrame, ExternalLayerSource,
    PLAIN_PAD, RasterCache,
};
use crate::surface_bridge::{Nv12SurfaceEncoder, ZeroCopyNv12Surface};

mod ground;
mod programs;
pub(crate) mod shutter;
mod worlds;
#[cfg(test)]
pub(crate) use programs::{effects_reaching, texts_reaching};

/// Export dithering mode applied in the final finish pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DitherMode {
    #[default]
    None,
    Ordered,
    BlueNoise,
}

/// One shutter sample per this many output pixels covered by the fastest move in the picture.
const SHUTTER_SAMPLE_SPACING_PX: f64 = 8.0;
/// The most samples an automatic count takes: 32 draws of a frame.
const MOST_AUTO_SAMPLES: u32 = 32;

fn tree_opts<'a>(opts: &RenderFrameOptions, fonts: &'a FontRegistry) -> RenderTreeOptions<'a> {
    RenderTreeOptions {
        design: opts.design,
        include_finish: opts.include_finish,
        fonts: Some(fonts),
        shape_text: true,
    }
}

/// The scene a frame shows. What is the same at every moment of it is worked out once: a frame with
/// an open shutter asks for its tree up to 34 times.
struct Shot<'a> {
    doc: &'a Document,
    scene_id: &'a str,
    ready: ReadyScene,
    /// A number for the whole document, for what programs keep from frame to frame.
    hash: OnceCell<u64>,
    /// The same with its motion as written, when time is bent in it.
    unbent: OnceCell<Option<ReadyScene>>,
}

impl<'a> Shot<'a> {
    fn of(
        doc: &'a Document,
        scene_id: &'a str,
        opts: &RenderFrameOptions,
        fonts: &FontRegistry,
    ) -> Result<Self, RenderError> {
        let ready = ReadyScene::of(doc, scene_id, &tree_opts(opts, fonts), false)
            .map_err(|e| RenderError::Render(e.to_string()))?;
        Ok(Self {
            doc,
            scene_id,
            ready,
            hash: OnceCell::new(),
            unbent: OnceCell::new(),
        })
    }

    /// The scene's render tree at one moment.
    fn tree(
        &self,
        time: f64,
        opts: &RenderFrameOptions,
        fonts: &FontRegistry,
    ) -> Result<RenderTree, RenderError> {
        self.tree_of(&self.ready, time, opts, fonts)
    }

    /// The same moment of the motion as it is written, whatever bends time in the scene: what a
    /// program remembers, and what it looks back at, is the same however often it shows.
    fn written(
        &self,
        time: f64,
        opts: &RenderFrameOptions,
        fonts: &FontRegistry,
    ) -> Result<RenderTree, RenderError> {
        let unbent = self.unbent.get_or_init(|| self.ready.unbent());
        self.tree_of(unbent.as_ref().unwrap_or(&self.ready), time, opts, fonts)
    }

    fn tree_of(
        &self,
        ready: &ReadyScene,
        time: f64,
        opts: &RenderFrameOptions,
        fonts: &FontRegistry,
    ) -> Result<RenderTree, RenderError> {
        let mut tree = ready
            .picture(time, 1.0 / opts.fps.max(1.0), &tree_opts(opts, fonts))
            .map_err(|e| RenderError::Render(e.to_string()))?;
        if !opts.skip_effects.is_empty() {
            drop_effects(&mut tree.nodes, &opts.skip_effects);
        }
        if !opts.blank_text.is_empty() {
            blank_text(&mut tree.nodes, &opts.blank_text);
        }
        if !opts.show_cut.is_empty() {
            show_cut(&mut tree.nodes, &opts.show_cut);
        }
        Ok(tree)
    }

    fn hash(&self) -> u64 {
        *self.hash.get_or_init(|| {
            let mut hash = DefaultHasher::new();
            let mut add = |part: serde_json::Result<String>| {
                part.unwrap_or_default().hash(&mut hash);
            };
            let doc = self.doc;
            // Components live in scenes of their own, so all of them count.
            for scene in &doc.scenes {
                add(serde_json::to_string(scene));
            }
            add(serde_json::to_string(&doc.extra));
            // The beats a step may have moved to.
            add(serde_json::to_string(&(
                &doc.rhythm,
                &doc.cues,
                &doc.data_lists,
                doc.board.as_ref().map(|b| &b.music),
            )));
            hash.finish()
        })
    }
}

/// Leaves the letters of these texts undrawn. Their boxes and effects stay, so a program on one
/// still paints whatever it paints without letters.
fn blank_text(nodes: &mut [RenderNode], ids: &[String]) {
    for node in nodes {
        if ids.contains(&node.id)
            && let RenderNodeKind::Text(text) = &mut node.kind
        {
            node.fill_enabled = false;
            node.stroke_width = 0.0;
            node.strokes.clear();
            node.shadow = None;
            node.shadows.clear();
            for unit in &mut text.units {
                unit.fill_enabled = false;
                unit.stroke_width = 0.0;
                unit.strokes.clear();
            }
        }
        blank_text(&mut node.children, ids);
    }
}

fn show_cut(nodes: &mut [RenderNode], ids: &[String]) {
    for node in nodes {
        for fx in (node.effects.iter_mut()).filter(|fx| ids.contains(&fx.operation_id)) {
            if let Some(program) = &mut fx.program {
                program.code.insert_str(0, "//! show cut\n");
            }
        }
        show_cut(&mut node.children, ids);
    }
}

fn drop_effects(nodes: &mut [RenderNode], skip: &[String]) {
    for node in nodes {
        node.effects.retain(|fx| !skip.contains(&fx.operation_id));
        drop_effects(&mut node.children, skip);
    }
}

fn collect_media<'a>(nodes: &'a [RenderNode], out: &mut HashMap<&'a str, &'a RenderMediaState>) {
    for node in nodes {
        if let Some(media) = &node.media {
            out.insert(node.id.as_str(), media);
        }
        collect_media(&node.children, out);
    }
}

fn hold_media(nodes: &mut [RenderNode], held: &HashMap<&str, &RenderMediaState>) {
    for node in nodes {
        if let (Some(media), Some(frame)) = (node.media.as_mut(), held.get(node.id.as_str())) {
            media.clone_from(frame);
        }
        hold_media(&mut node.children, held);
    }
}

/// Per-frame rendering options for `GpuCompositor`.
#[derive(Debug, Clone)]
pub struct RenderFrameOptions {
    /// Target output width in pixels (`None` uses the scene's logical width).
    pub width: Option<u32>,
    /// Target output height in pixels (`None` uses the scene's logical height).
    pub height: Option<u32>,
    /// Design canvas mode (skips animations, finish plates, and playback visibility).
    pub design: bool,
    /// Include scene finish and letterbox plates when `!design`.
    pub include_finish: bool,
    /// Suppress film grain for deterministic pixel quality analysis.
    pub no_grain: bool,
    /// Output dithering mode.
    pub dither: DitherMode,
    /// Explicit shutter motion-blur sample count (`1` = disabled, `0` = auto: as many as the
    /// fastest move in the picture needs for copies at most 8 px apart, up to 32, and one draw
    /// for a frame where nothing moves). An explicit count is 16 at most.
    pub shutter_samples: u32,
    /// The shutter angle in degrees for this render (render `motionBlur` x 360), in place of the
    /// scene's own; `None` keeps the scene's.
    pub shutter_angle: Option<f64>,
    /// Frame rate used to convert `shutter_angle` (degrees) into a time window.
    pub fps: f64,
    /// Monotonic frame index for temporal blue-noise dithering.
    pub frame_index: u32,
    /// Layer IDs hidden for this render pass.
    pub hide: Vec<String>,
    /// When `Some`, only these layer IDs (plus their ancestor containers) are drawn.
    pub solo: Option<Vec<String>>,
    /// Optional CSS solid color overriding the scene background.
    pub background_override: Option<String>,
    /// Animation ids of effects left out of the picture (a check draws a program on and off).
    pub skip_effects: Vec<String>,
    /// Text layer IDs whose letters are left out while their effects still run.
    pub blank_text: Vec<String>,
    /// Animation ids of programs that paint the pixels whose loops ran out of turns magenta.
    pub show_cut: Vec<String>,
    /// Clear the canvas to transparent `(0, 0, 0, 0)` instead of drawing the scene background.
    pub transparent_background: bool,
}

impl Default for RenderFrameOptions {
    fn default() -> Self {
        Self {
            width: None,
            height: None,
            design: false,
            include_finish: true,
            no_grain: false,
            dither: DitherMode::None,
            shutter_samples: 1,
            shutter_angle: None,
            fps: 30.0,
            frame_index: 0,
            hide: Vec::new(),
            solo: None,
            background_override: None,
            skip_effects: Vec::new(),
            blank_text: Vec::new(),
            show_cut: Vec::new(),
            transparent_background: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct ClipRegion {
    rect_uv: [f32; 4],
    radius_px: f32,
    active: bool,
    /// The empty border around a plain side of a place, as parts of its picture; 0 for the rest.
    /// Such a side reaches half a pixel on, so nothing shines through where two sides meet.
    border: [f32; 2],
}

/// Lazily allocated 5-mip `Rgba16Float` pyramid for optical HDR bloom and halation.
struct BloomPyramid {
    mips: Vec<RenderTarget>,
}

impl BloomPyramid {
    fn new(device: &wgpu::Device, width: u32, height: u32) -> Self {
        let mut mips = Vec::with_capacity(5);
        let mut w = (width / 2).max(1);
        let mut h = (height / 2).max(1);
        for level in 0..5 {
            mips.push(RenderTarget::new(
                device,
                w,
                h,
                wgpu::TextureFormat::Rgba16Float,
                &format!("kino-bloom-mip-{level}"),
            ));
            if w == 1 && h == 1 {
                break;
            }
            w = (w / 2).max(1);
            h = (h / 2).max(1);
        }
        Self { mips }
    }
}

pub(crate) struct TargetPool {
    width: u32,
    height: u32,
    color_space: ColorSpace,
    format: wgpu::TextureFormat,
    main: RenderTarget,
    alt: RenderTarget,
    scratch_a: RenderTarget,
    scratch_b: RenderTarget,
    aux_a: RenderTarget,
    aux_b: RenderTarget,
    /// Display-encoded `Rgba8Unorm` output target for `LinearHdr` scenes (None for `Srgb`).
    output: Option<RenderTarget>,
    /// Lazily allocated 16-bit float shutter accumulator (only created when `samples > 1`).
    accum: Option<RenderTarget>,
    /// Lazily allocated 16-bit float bloom/halation pyramid (only created when bloom/halation > 0).
    bloom: Option<BloomPyramid>,
}

fn target_format(color_space: ColorSpace) -> wgpu::TextureFormat {
    match color_space {
        ColorSpace::Srgb => wgpu::TextureFormat::Rgba8Unorm,
        ColorSpace::LinearHdr => wgpu::TextureFormat::Rgba16Float,
    }
}

impl TargetPool {
    fn new(device: &wgpu::Device, width: u32, height: u32, color_space: ColorSpace) -> Self {
        let format = target_format(color_space);
        let output = (color_space == ColorSpace::LinearHdr).then(|| {
            RenderTarget::new(
                device,
                width,
                height,
                wgpu::TextureFormat::Rgba8Unorm,
                "kino-hdr-output",
            )
        });
        Self {
            width,
            height,
            color_space,
            format,
            main: RenderTarget::new(device, width, height, format, "kino-main"),
            alt: RenderTarget::new(device, width, height, format, "kino-alt"),
            scratch_a: RenderTarget::new(device, width, height, format, "kino-scratch-a"),
            scratch_b: RenderTarget::new(device, width, height, format, "kino-scratch-b"),
            aux_a: RenderTarget::new(device, width, height, format, "kino-aux-a"),
            aux_b: RenderTarget::new(device, width, height, format, "kino-aux-b"),
            output,
            accum: None,
            bloom: None,
        }
    }

    fn output_target(&self) -> &RenderTarget {
        self.output.as_ref().unwrap_or(&self.main)
    }

    fn ensure_accum(&mut self, device: &wgpu::Device) -> &RenderTarget {
        self.accum.get_or_insert_with(|| {
            RenderTarget::new(
                device,
                self.width,
                self.height,
                wgpu::TextureFormat::Rgba16Float,
                "kino-accum",
            )
        })
    }

    fn ensure_bloom(&mut self, device: &wgpu::Device) -> &BloomPyramid {
        let w = self.width;
        let h = self.height;
        self.bloom
            .get_or_insert_with(|| BloomPyramid::new(device, w, h))
    }
}

/// A frame the GPU stopped after this long was stopped for what is in it.
const OWN_DOING: Duration = Duration::from_secs(1);

/// Reusable GPU frame compositor backed by `wgpu` (Metal on macOS).
pub struct GpuCompositor {
    ctx: GpuContext,
    raster_cache: RasterCache,
    lut_cache: LutCache,
    fonts: FontRegistry,
    nv12_encoder: Nv12SurfaceEncoder,
    targets: Option<TargetPool>,
    staging: Option<StagingReadback>,
    depth_frames: HashMap<Option<String>, ExternalDepthFrame>,
    /// Compiled GPU programs and their kept states, made when a scene first runs one.
    programs: Option<ProgramStore>,
    /// The moment of the open shutter that is drawn, when a frame takes several.
    shutter: Option<Moment>,
}

impl GpuCompositor {
    /// Initializes the GPU device, compiled WGSL pipelines, LRU raster/LUT caches, and NV12 encoder.
    pub fn new() -> Result<Self, RenderError> {
        let ctx = GpuContext::new()?;
        let nv12_encoder = Nv12SurfaceEncoder::new(&ctx.device);
        Ok(Self {
            ctx,
            raster_cache: RasterCache::new(DEFAULT_CACHE_MAX_ENTRIES, DEFAULT_CACHE_MAX_BYTES),
            lut_cache: LutCache::new(16),
            fonts: FontRegistry::with_bundled(),
            nv12_encoder,
            targets: None,
            staging: None,
            depth_frames: HashMap::new(),
            programs: None,
            shutter: None,
        })
    }

    /// Attaches a pure normalized depth sidecar frame (`0.0` = near, `1.0` = far) directly on
    /// this compositor for a specific `media_layer_id` or as the scene-wide default (`None`).
    pub fn set_depth_frame(&mut self, media_layer_id: Option<&str>, frame: ExternalDepthFrame) {
        self.depth_frames
            .insert(media_layer_id.map(str::to_string), frame);
    }

    /// Clears all depth sidecar frames attached directly on this compositor.
    pub fn clear_depth_frames(&mut self) {
        self.depth_frames.clear();
    }

    pub fn adapter_name(&self) -> &str {
        &self.ctx.adapter_name
    }

    pub fn context(&self) -> &GpuContext {
        &self.ctx
    }

    pub fn raster_cache(&self) -> &RasterCache {
        &self.raster_cache
    }

    pub fn raster_cache_mut(&mut self) -> &mut RasterCache {
        &mut self.raster_cache
    }

    pub fn lut_cache(&self) -> &LutCache {
        &self.lut_cache
    }

    pub fn lut_cache_mut(&mut self) -> &mut LutCache {
        &mut self.lut_cache
    }

    pub fn fonts(&self) -> &FontRegistry {
        &self.fonts
    }

    pub fn fonts_mut(&mut self) -> &mut FontRegistry {
        &mut self.fonts
    }

    /// Allocates a zero-copy macOS `IOSurface`-backed NV12 surface compatible with this device.
    pub fn create_nv12_surface(
        &self,
        width: u32,
        height: u32,
    ) -> Result<ZeroCopyNv12Surface, RenderError> {
        ZeroCopyNv12Surface::new(&self.ctx.device, width, height)
    }

    /// Renders a scene frame and reads back tightly-packed RGBA8 bytes (`width * height * 4`).
    pub fn render_frame_rgba(
        &mut self,
        doc: &Document,
        scene_id: &str,
        time: f64,
        opts: &RenderFrameOptions,
        external: Option<&dyn ExternalLayerSource>,
    ) -> Result<Vec<u8>, RenderError> {
        self.watched(|this| {
            let (w, h, _) = this.render_scene_gpu(doc, scene_id, time, opts, external)?;
            this.read_picture(w, h)
        })
    }

    fn read_picture(&mut self, w: u32, h: u32) -> Result<Vec<u8>, RenderError> {
        let pool = self.targets.as_ref().expect("target pool allocated");
        self.ctx
            .readback_texture(&pool.output_target().texture, w, h, &mut self.staging)
    }

    /// Draws, and makes sure no program was stopped by the GPU on the way: such a frame comes back
    /// blank without any error. Another app's work can take a short frame down with it, so that one
    /// is drawn once more with nothing kept; a long one, or a second one, is the program's error.
    fn watched<T>(
        &mut self,
        mut draw: impl FnMut(&mut Self) -> Result<T, RenderError>,
    ) -> Result<T, RenderError> {
        let mut again = false;
        loop {
            if let Some(programs) = &mut self.programs {
                programs.watch.start_frame();
            }
            let started = Instant::now();
            let drawn = draw(self);
            let Some(programs) = &mut self.programs else {
                return drawn;
            };
            let looked = programs.watch.look(&self.ctx.device, &self.ctx.queue);
            if !programs.watch.stopped() {
                return drawn.and_then(|drawn| looked.map(|()| drawn));
            }
            // Whatever was drawn beside it may be blank as well.
            self.programs = None;
            self.raster_cache.clear();
            if again || started.elapsed() > OWN_DOING {
                return drawn.and_then(|_| Err(looked.expect_err("it was stopped")));
            }
            again = true;
        }
    }

    /// What each program cost in the frame drawn last.
    pub fn program_times(&self) -> &[ProgramTime] {
        self.programs.as_ref().map_or(&[], |p| p.watch.times())
    }

    /// Renders a scene frame into an `RgbaFrameBuffer` compatible with export pipelines.
    pub fn render_frame_buffer(
        &mut self,
        doc: &Document,
        scene_id: &str,
        time: f64,
        opts: &RenderFrameOptions,
        external: Option<&dyn ExternalLayerSource>,
    ) -> Result<RgbaFrameBuffer, RenderError> {
        self.watched(|this| {
            let (w, h, _) = this.render_scene_gpu(doc, scene_id, time, opts, external)?;
            RgbaFrameBuffer::new(w, h, this.read_picture(w, h)?)
        })
    }

    /// Renders a scene frame directly into a zero-copy macOS NV12 `IOSurface` (no CPU readback).
    pub fn render_frame_nv12_surface(
        &mut self,
        doc: &Document,
        scene_id: &str,
        time: f64,
        opts: &RenderFrameOptions,
        external: Option<&dyn ExternalLayerSource>,
        surface: &ZeroCopyNv12Surface,
    ) -> Result<(), RenderError> {
        let mut nv12_opts = opts.clone();
        nv12_opts.width = Some(surface.width);
        nv12_opts.height = Some(surface.height);
        self.watched(|this| this.render_scene_gpu(doc, scene_id, time, &nv12_opts, external))?;
        let pool = self.targets.as_ref().expect("target pool allocated");
        let view = &pool.output_target().view;
        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("kino-nv12-encode"),
            });
        self.nv12_encoder
            .encode_into(&self.ctx.device, &mut encoder, view, surface);
        self.ctx.queue.submit(Some(encoder.finish()));
        Ok(())
    }

    /// Renders a pre-built `RenderTree` directly to RGBA bytes.
    pub fn render_tree_rgba(
        &mut self,
        tree: &RenderTree,
        opts: &RenderFrameOptions,
        external: Option<&dyn ExternalLayerSource>,
    ) -> Result<Vec<u8>, RenderError> {
        let w = opts
            .width
            .unwrap_or_else(|| tree.width.round().max(1.0) as u32)
            .max(1);
        let h = opts
            .height
            .unwrap_or_else(|| tree.height.round().max(1.0) as u32)
            .max(1);
        self.ensure_targets(w, h, ColorSpace::Srgb);
        self.shutter = None;
        self.watched(|this| {
            this.render_single_tree(tree, w, h, opts, external, None, None, true)?;
            this.read_picture(w, h)
        })
    }

    fn ensure_targets(&mut self, width: u32, height: u32, color_space: ColorSpace) {
        let needs_alloc = self
            .targets
            .as_ref()
            .is_none_or(|t| t.width != width || t.height != height || t.color_space != color_space);
        if needs_alloc {
            self.targets = Some(TargetPool::new(
                &self.ctx.device,
                width,
                height,
                color_space,
            ));
        }
    }

    /// Builds all of these GPU programs at once, for drawing them one after another soon: each
    /// takes 50 to 200 ms alone. A program with a mistake is told when it is drawn.
    pub fn build_programs<'c>(&mut self, codes: impl Iterator<Item = &'c str>, space: ColorSpace) {
        let device = &self.ctx.device;
        self.programs
            .get_or_insert_with(|| ProgramStore::new(device))
            .build_all(device, codes, target_format(space));
    }

    fn render_scene_gpu(
        &mut self,
        doc: &Document,
        scene_id: &str,
        time: f64,
        opts: &RenderFrameOptions,
        external: Option<&dyn ExternalLayerSource>,
    ) -> Result<(u32, u32, bool), RenderError> {
        self.raster_cache.start_frame();
        let shot = Shot::of(doc, scene_id, opts, &self.fonts)?;
        let base_tree = shot.tree(time, opts, &self.fonts)?;
        let color_space = doc
            .scenes
            .iter()
            .find(|s| s.id == scene_id)
            .map_or(ColorSpace::Srgb, |s| s.color_space);
        let w = opts
            .width
            .unwrap_or_else(|| base_tree.width.round().max(1.0) as u32)
            .max(1);
        let h = opts
            .height
            .unwrap_or_else(|| base_tree.height.round().max(1.0) as u32)
            .max(1);
        self.ensure_targets(w, h, color_space);

        let shutter_deg = opts
            .shutter_angle
            .or(base_tree.shutter_angle)
            .unwrap_or(0.0)
            .clamp(0.0, 360.0);
        let fps = opts.fps.max(1.0);
        let angle = if shutter_deg > 0.0 {
            shutter_deg
        } else {
            180.0
        };
        let window_s = (angle / 360.0) / fps;
        let asked = opts.shutter_samples.clamp(0, 16);
        let blurs = asked > 1 || (asked == 0 && shutter_deg > 1.0 && !opts.design);
        let mut samples = 1;
        let (mut from, mut open_s) = (time, 0.0);
        if blurs {
            // The shutter never crosses a cut, so every moment of the frame is of its own shot.
            let open = (time - window_s / 2.0).max(0.0);
            let close = (time + window_s / 2.0).min(base_tree.duration.max(0.0));
            let tree = |at: f64| shot.tree(at, opts, &self.fonts);
            let open = shutter::until_cut(&base_tree, open, tree)?;
            let close = shutter::until_cut(&base_tree, close, tree)?;
            (from, open_s) = (open.time, (close.time - open.time).max(0.0));
            if open_s > 0.0 && asked > 1 {
                samples = asked;
            } else if open_s > 0.0 {
                // Only a frame that moves is drawn more than once: the reach of the fastest move
                // while the shutter is open, in output pixels, one draw per 8 px.
                let px =
                    shutter::shutter_reach(&open, &close) * (w as f64 / base_tree.width.max(1.0));
                if px >= 0.5 {
                    samples = ((px / SHUTTER_SAMPLE_SPACING_PX).ceil() as u32)
                        .clamp(2, MOST_AUTO_SAMPLES);
                }
            }
        }

        self.shutter = (samples > 1).then(|| Moment {
            share: open_s / f64::from(samples),
            nth: 0,
            of: samples,
        });
        if samples <= 1 {
            self.render_single_tree(&base_tree, w, h, opts, external, Some(&shot), None, true)?;
            return Ok((w, h, false));
        }

        // Lazily allocate the Rgba16Float accumulator only when motion blur runs (>1 sample).
        {
            let pool = self.targets.as_mut().expect("target pool allocated");
            pool.ensure_accum(&self.ctx.device);
        }

        let weight = 1.0 / samples as f32;
        // Footage keeps one picture per frame: each sample shows the frame's own media frame.
        let mut held = HashMap::new();
        collect_media(&base_tree.nodes, &mut held);
        // For LinearHdr, integrate linear light across shutter samples BEFORE bloom & AgX tone-map.
        let run_per_sample_finish = color_space == ColorSpace::Srgb;

        for s in 0..samples {
            if let Some(moment) = &mut self.shutter {
                moment.nth = s;
            }
            let sample_t = from + (f64::from(s) + 0.5) / f64::from(samples) * open_s;
            let mut tree = shot.tree(sample_t, opts, &self.fonts)?;
            hold_media(&mut tree.nodes, &held);
            self.render_single_tree(
                &tree,
                w,
                h,
                opts,
                external,
                Some(&shot),
                Some(Held {
                    at: sample_t,
                    frame: time,
                    media: &held,
                }),
                run_per_sample_finish,
            )?;

            let pool = self.targets.as_ref().expect("target pool allocated");
            let accum = pool.accum.as_ref().expect("accum target allocated");
            let mut enc = self
                .ctx
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("kino-shutter-accum"),
                });
            let u = AccumUniforms {
                params: [weight, if s == 0 { 1.0 } else { 0.0 }, 0.0, 0.0],
            };
            let ubuf = create_uniform_buf(&self.ctx.device, &self.ctx.queue, &u, "accum-u");
            let bg = self
                .ctx
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("accum-bg"),
                    layout: &self.ctx.accum_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: ubuf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&pool.main.view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Sampler(&self.ctx.linear_sampler),
                        },
                    ],
                });
            let load = if s == 0 {
                wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
            } else {
                wgpu::LoadOp::Load
            };
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("accum-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &accum.view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&self.ctx.accum_pipeline);
                pass.set_bind_group(0, &bg, &[]);
                pass.draw(0..3, 0..1);
            }
            self.ctx.queue.submit(Some(enc.finish()));
        }

        if color_space == ColorSpace::LinearHdr {
            // Run pyramidal HDR bloom/halation + AgX tone-map once on the linear shutter buffer.
            self.run_finish_from_accum(&base_tree, w, h, opts);
            return Ok((w, h, true));
        }

        // Resolve Rgba16Float accumulator down to Rgba8Unorm in pool.main for readback/NV12.
        {
            let pool = self.targets.as_ref().expect("target pool allocated");
            let accum = pool.accum.as_ref().expect("accum target allocated");
            let mut enc = self
                .ctx
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("kino-shutter-resolve"),
                });
            let u = AccumUniforms {
                params: [1.0, 0.0, 0.0, 0.0],
            };
            let ubuf = create_uniform_buf(&self.ctx.device, &self.ctx.queue, &u, "accum-resolve-u");
            let bg = self
                .ctx
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("accum-resolve-bg"),
                    layout: &self.ctx.accum_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: ubuf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&accum.view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Sampler(&self.ctx.linear_sampler),
                        },
                    ],
                });
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("accum-resolve-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &pool.main.view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&self.ctx.accum_resolve_pipeline);
                pass.set_bind_group(0, &bg, &[]);
                pass.draw(0..3, 0..1);
            }
            self.ctx.queue.submit(Some(enc.finish()));
        }

        Ok((w, h, true))
    }
}

/// Adapter implementing `crate::ffmpeg_pipe::FrameRenderer` on top of `GpuCompositor`.
pub struct CompositorFrameRenderer<'a> {
    pub compositor: &'a mut GpuCompositor,
    pub document: &'a Document,
    pub scene_id: String,
    pub options: RenderFrameOptions,
    pub external: Option<&'a dyn ExternalLayerSource>,
    frame_counter: u32,
}

impl<'a> CompositorFrameRenderer<'a> {
    pub fn new(
        compositor: &'a mut GpuCompositor,
        document: &'a Document,
        scene_id: impl Into<String>,
        options: RenderFrameOptions,
        external: Option<&'a dyn ExternalLayerSource>,
    ) -> Self {
        Self {
            compositor,
            document,
            scene_id: scene_id.into(),
            options,
            external,
            frame_counter: 0,
        }
    }
}

impl FrameRenderer for CompositorFrameRenderer<'_> {
    fn render_frame(
        &mut self,
        time_secs: f64,
        width: u32,
        height: u32,
    ) -> Result<RgbaFrameBuffer, RenderError> {
        let mut opts = self.options.clone();
        opts.width = Some(width.max(1));
        opts.height = Some(height.max(1));
        opts.frame_index = self.frame_counter;
        self.frame_counter = self.frame_counter.wrapping_add(1);
        self.compositor.render_frame_buffer(
            self.document,
            &self.scene_id,
            time_secs,
            &opts,
            self.external,
        )
    }
}

impl GpuCompositor {
    #[allow(clippy::too_many_arguments)]
    fn render_single_tree(
        &mut self,
        tree: &RenderTree,
        width: u32,
        height: u32,
        opts: &RenderFrameOptions,
        external: Option<&dyn ExternalLayerSource>,
        shot: Option<&Shot<'_>>,
        held: Option<Held<'_>>,
        run_finish: bool,
    ) -> Result<(), RenderError> {
        let color_space = self
            .targets
            .as_ref()
            .expect("target pool allocated")
            .color_space;
        let fin = tree.finish.as_ref();
        let halation = if opts.include_finish && !opts.design {
            fin.and_then(|f| f.halation).unwrap_or(0.0) as f32
        } else {
            0.0
        };
        let bloom_amt = if opts.include_finish && !opts.design {
            fin.and_then(|f| f.extra.get("bloom"))
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(0.0) as f32
        } else {
            0.0
        };
        // Lazily allocate the HDR bloom pyramid ONLY when bloom or halation is active in LinearHdr.
        if run_finish
            && color_space == ColorSpace::LinearHdr
            && (halation > 0.001 || bloom_amt > 0.001)
        {
            let pool = self.targets.as_mut().expect("target pool allocated");
            pool.ensure_bloom(&self.ctx.device);
        }

        let pool = self.targets.as_ref().expect("target pool allocated");
        programs::build_all(
            &mut self.programs,
            &self.ctx.device,
            &tree.nodes,
            pool.format,
        );
        let hidden: HashSet<&str> = opts.hide.iter().map(String::as_str).collect();
        let solo_allow: Option<HashSet<&str>> = opts.solo.as_ref().map(|ids| {
            let requested: HashSet<&str> = ids.iter().map(String::as_str).collect();
            let mut allow = HashSet::new();
            collect_solo_ancestors(&tree.nodes, &requested, &mut allow);
            allow
        });

        let mut enc = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("kino-frame"),
            });

        // 1. Background pass -> pool.main
        encode_background_pass(
            &self.ctx,
            &mut enc,
            &pool.main.view,
            tree,
            width,
            height,
            opts,
            color_space,
        );

        // 2. Layers in painter's order -> pool.main
        let scene_w = tree.width.max(1.0) as f32;
        let scene_h = tree.height.max(1.0) as f32;
        let scale_x = width as f32 / scene_w;
        let scale_y = height as f32 / scene_h;
        let raster_scale = scale_x.max(scale_y).clamp(0.1, 4.0);

        let mut pass_ctx = NodePassCtx {
            ctx: &self.ctx,
            raster_cache: &mut self.raster_cache,
            lut_cache: &mut self.lut_cache,
            fonts: &self.fonts,
            external,
            depth_frames: &self.depth_frames,
            pool,
            color_space,
            camera: tree.camera.as_ref().map(|c| c.state),
            inside: None,
            looked: None,
            world: None,
            cards: None,
            shot,
            written: false,
            opts,
            in_echo_sample: false,
            scene_w,
            scene_h,
            out_w: width,
            out_h: height,
            raster_scale,
            time: tree.time,
            design: opts.design,
            hidden: &hidden,
            solo_allow: solo_allow.as_ref(),
            programs: &mut self.programs,
            scene_hash: None,
            shutter: self.shutter,
            program_depth: 0,
            ahead: false,
            taken: programs::taken_layers(&tree.nodes, &|id| {
                !hidden.contains(id) && solo_allow.as_ref().is_none_or(|allow| allow.contains(id))
            }),
            copies: Vec::new(),
            tree_now: None,
            around: None,
            held,
        };

        render_node_list(
            &mut pass_ctx,
            &mut enc,
            &tree.nodes,
            &pool.main,
            ClipRegion::default(),
        )?;

        // 3. Scene finish + pyramidal HDR bloom/halation + AgX tone-map + letterbox + dither
        if run_finish {
            encode_finish_stage(
                &self.ctx,
                &mut enc,
                pool,
                &pool.main,
                tree,
                width,
                height,
                scale_y,
                raster_scale,
                opts,
            );
        }

        self.ctx.queue.submit(Some(enc.finish()));
        Ok(())
    }

    fn run_finish_from_accum(
        &mut self,
        tree: &RenderTree,
        width: u32,
        height: u32,
        opts: &RenderFrameOptions,
    ) {
        let fin = tree.finish.as_ref();
        let halation = if opts.include_finish && !opts.design {
            fin.and_then(|f| f.halation).unwrap_or(0.0) as f32
        } else {
            0.0
        };
        let bloom_amt = if opts.include_finish && !opts.design {
            fin.and_then(|f| f.extra.get("bloom"))
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(0.0) as f32
        } else {
            0.0
        };
        if halation > 0.001 || bloom_amt > 0.001 {
            let pool = self.targets.as_mut().expect("target pool allocated");
            pool.ensure_bloom(&self.ctx.device);
        }
        let pool = self.targets.as_ref().expect("target pool allocated");
        let accum = pool.accum.as_ref().expect("accum target allocated");
        let scene_w = tree.width.max(1.0) as f32;
        let scene_h = tree.height.max(1.0) as f32;
        let scale_x = width as f32 / scene_w;
        let scale_y = height as f32 / scene_h;
        let raster_scale = scale_x.max(scale_y).clamp(0.1, 4.0);
        let mut enc = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("kino-hdr-accum-finish"),
            });
        encode_finish_stage(
            &self.ctx,
            &mut enc,
            pool,
            accum,
            tree,
            width,
            height,
            scale_y,
            raster_scale,
            opts,
        );
        self.ctx.queue.submit(Some(enc.finish()));
    }
}

#[allow(clippy::too_many_arguments)]
fn encode_finish_stage(
    ctx: &GpuContext,
    enc: &mut wgpu::CommandEncoder,
    pool: &TargetPool,
    src_rt: &RenderTarget,
    tree: &RenderTree,
    width: u32,
    height: u32,
    scale_y: f32,
    raster_scale: f32,
    opts: &RenderFrameOptions,
) {
    let color_space = pool.color_space;
    let is_hdr = color_space == ColorSpace::LinearHdr;
    let finish_active = is_hdr
        || (opts.include_finish && !opts.design && tree.finish.is_some())
        || (opts.include_finish && !opts.design && tree.letterbox_bar_px > 0.0)
        || opts.dither != DitherMode::None;

    if !finish_active {
        return;
    }

    let fin = if opts.include_finish && !opts.design {
        tree.finish.as_ref()
    } else {
        None
    };
    let soften = fin.and_then(|f| f.soften).unwrap_or(0.0) as f32;
    let halation = fin.and_then(|f| f.halation).unwrap_or(0.0) as f32;
    let bloom_amt = fin
        .and_then(|f| f.extra.get("bloom"))
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.0) as f32;
    let black_lift = fin.and_then(|f| f.black_lift).unwrap_or(0.0) as f32;
    let vignette = fin.and_then(|f| f.vignette).unwrap_or(0.0) as f32;
    let grain = if opts.no_grain {
        0.0
    } else {
        fin.and_then(|f| f.grain).unwrap_or(0.0) as f32
    };
    let haze = fin.and_then(|f| f.haze).unwrap_or(0.0) as f32;
    let dither_mode = match opts.dither {
        DitherMode::None => 0.0,
        DitherMode::Ordered => 1.0,
        DitherMode::BlueNoise => 2.0,
    };
    let bar_px = if opts.include_finish && !opts.design {
        (tree.letterbox_bar_px as f32) * scale_y
    } else {
        0.0
    };

    let needs_blur = if is_hdr {
        soften > 0.001
    } else {
        soften > 0.001 || halation > 0.001
    };
    let blur_view = if needs_blur {
        let sigma = (4.0 * raster_scale).clamp(1.0, 24.0);
        encode_blur_2pass(
            ctx,
            enc,
            &src_rt.view,
            &pool.scratch_b,
            &pool.scratch_a,
            width,
            height,
            sigma,
            color_space,
        );
        &pool.scratch_a.view
    } else {
        &src_rt.view
    };

    let bloom_view = if is_hdr && (halation > 0.001 || bloom_amt > 0.001) {
        if let Some(ref pyramid) = pool.bloom {
            encode_bloom_pyramid(ctx, enc, &src_rt.view, width, height, pyramid);
            &pyramid.mips[0].view
        } else {
            &ctx.dummy_2d.view
        }
    } else {
        &ctx.dummy_2d.view
    };

    let u = FinishUniforms {
        f0: [black_lift, halation, vignette, grain],
        f1: [soften, haze, dither_mode, tree.time as f32],
        viewport: [width as f32, height as f32, bar_px, opts.frame_index as f32],
        hdr: [if is_hdr { 1.0 } else { 0.0 }, bloom_amt, 1.0, 0.0],
    };
    let ubuf = create_uniform_buf(&ctx.device, &ctx.queue, &u, "finish-u");
    let bg = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("finish-bg"),
        layout: &ctx.finish_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: ubuf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&src_rt.view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(blur_view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::Sampler(&ctx.linear_sampler),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(bloom_view),
            },
        ],
    });

    let dest_view = if is_hdr {
        &pool.output_target().view
    } else {
        &pool.alt.view
    };

    {
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("finish-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: dest_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&ctx.finish_pipeline);
        pass.set_bind_group(0, &bg, &[]);
        pass.draw(0..3, 0..1);
    }

    if !is_hdr {
        copy_rt(enc, &pool.alt, &pool.main);
    }
}

/// Runs the 5-mip Jimenez 13-tap downsample + 9-tap tent upsample HDR bloom & optical halation pyramid.
fn encode_bloom_pyramid(
    ctx: &GpuContext,
    enc: &mut wgpu::CommandEncoder,
    src_view: &wgpu::TextureView,
    src_w: u32,
    src_h: u32,
    pyramid: &BloomPyramid,
) {
    if pyramid.mips.is_empty() {
        return;
    }

    // 1. Progressive downsample chain: src -> mip[0] -> mip[1] -> ... -> mip[N-1]
    for level in 0..pyramid.mips.len() {
        let (in_view, in_w, in_h, is_prefilter) = if level == 0 {
            (src_view, src_w, src_h, 1.0_f32)
        } else {
            let prev = &pyramid.mips[level - 1];
            (&prev.view, prev.width, prev.height, 0.0_f32)
        };
        let dst = &pyramid.mips[level];
        let u = BloomUniforms {
            params: [
                1.0 / in_w.max(1) as f32,
                1.0 / in_h.max(1) as f32,
                0.55, // linear highlight threshold (pure white 1.0 + HDR > 1.0 emit strong scatter)
                0.35, // soft knee
            ],
            tint: [1.0, 1.0, 1.0, is_prefilter],
        };
        let ubuf = create_uniform_buf(&ctx.device, &ctx.queue, &u, "bloom-down-u");
        let bg = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("bloom-down-bg"),
            layout: &ctx.bloom_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: ubuf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(in_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&ctx.linear_sampler),
                },
            ],
        });
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("bloom-down-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &dst.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&ctx.bloom_down_pipeline);
        pass.set_bind_group(0, &bg, &[]);
        pass.draw(0..3, 0..1);
    }

    // 2. Progressive additive tent upsample chain: mip[N-1] -> ... -> mip[0]
    // Wider mips carry deeper warm/crimson spectral weighting (simulating red-emulsion film halation).
    const LEVEL_TINTS: [[f32; 3]; 5] = [
        [1.00, 0.78, 0.52],
        [1.00, 0.58, 0.28],
        [1.00, 0.36, 0.12],
        [1.00, 0.22, 0.06],
        [1.00, 0.16, 0.04],
    ];
    for level in (1..pyramid.mips.len()).rev() {
        let src = &pyramid.mips[level];
        let dst = &pyramid.mips[level - 1];
        let tint = LEVEL_TINTS[level.min(LEVEL_TINTS.len() - 1)];
        let u = BloomUniforms {
            params: [
                1.0 / src.width.max(1) as f32,
                1.0 / src.height.max(1) as f32,
                1.35, // tent radius
                0.78, // energy transfer weight
            ],
            tint: [tint[0], tint[1], tint[2], 0.0],
        };
        let ubuf = create_uniform_buf(&ctx.device, &ctx.queue, &u, "bloom-up-u");
        let bg = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("bloom-up-bg"),
            layout: &ctx.bloom_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: ubuf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&src.view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&ctx.linear_sampler),
                },
            ],
        });
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("bloom-up-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &dst.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&ctx.bloom_up_pipeline);
        pass.set_bind_group(0, &bg, &[]);
        pass.draw(0..3, 0..1);
    }
}

struct NodePassCtx<'a> {
    ctx: &'a GpuContext,
    raster_cache: &'a mut RasterCache,
    lut_cache: &'a mut LutCache,
    fonts: &'a FontRegistry,
    external: Option<&'a dyn ExternalLayerSource>,
    depth_frames: &'a HashMap<Option<String>, ExternalDepthFrame>,
    pool: &'a TargetPool,
    color_space: ColorSpace,
    camera: Option<CameraState>,
    /// The nested scene whose own camera is looking now.
    inside: Option<String>,
    /// The scene's camera while a layer it leaves alone is drawn: a drawn place looks through it.
    looked: Option<CameraState>,
    /// The drawn place the next layers stand in.
    world: Option<Rc<World>>,
    /// What stands in the place that is drawn next.
    cards: Option<Rc<Cards>>,
    shot: Option<&'a Shot<'a>>,
    /// Moments are those of the motion as it is written (`Shot::written`).
    written: bool,
    opts: &'a RenderFrameOptions,
    in_echo_sample: bool,
    scene_w: f32,
    scene_h: f32,
    out_w: u32,
    out_h: u32,
    raster_scale: f32,
    time: f64,
    design: bool,
    hidden: &'a HashSet<&'a str>,
    solo_allow: Option<&'a HashSet<&'a str>>,
    programs: &'a mut Option<ProgramStore>,
    /// Hash of the scene and what is hidden in it, worked out when a program first needs it.
    scene_hash: Option<u64>,
    /// The moment of the open shutter this draw is, when a frame takes several.
    shutter: Option<Moment>,
    /// How many programs deep this pass is: a program may read a layer that runs one too.
    program_depth: u8,
    /// A program's later frames are being drawn, so what they read runs ahead of the picture.
    ahead: bool,
    /// Layers a running transition program draws, so they are not drawn a second time.
    taken: Rc<HashSet<String>>,
    /// Which copy of each repeated group around it is being drawn: the group and the copy's number.
    copies: Vec<(String, usize)>,
    /// The scene at this frame's time, sampled when a program first reads other layers.
    tree_now: Option<Rc<RenderTree>>,
    /// The larger canvas being drawn, when a program reads past the edge of this one.
    around: Option<Rc<programs::Around>>,
    /// The footage of the frame, when this draw is one moment of its open shutter.
    held: Option<Held<'a>>,
}

/// One of the moments a frame is drawn at while the shutter is open.
#[derive(Clone, Copy)]
struct Moment {
    /// How much of the open time it stands for, in seconds.
    share: f64,
    /// Which one it is, from 0, and how many there are.
    nth: u32,
    of: u32,
}

/// Footage keeps one picture per frame, however often an open shutter draws it.
#[derive(Clone, Copy)]
struct Held<'a> {
    /// The moment that is drawn, and the frame's own.
    at: f64,
    frame: f64,
    media: &'a HashMap<&'a str, &'a RenderMediaState>,
}

impl NodePassCtx<'_> {
    /// The moment the footage in this draw is from.
    fn clip_time(&self) -> f64 {
        let held = self.held.filter(|held| held.at == self.time);
        held.map_or(self.time, |held| held.frame)
    }

    /// The same for the footage of `node`, whose time may be bent.
    fn clip_time_of(&self, node: &RenderNode) -> f64 {
        (node.bent).map_or_else(|| self.clip_time(), |bent| bent.time)
    }
}

/// The most a lens blurs any part of the layer, in scene pixels.
fn dof_blur_for_node(p: &NodePassCtx<'_>, node: &RenderNode) -> f64 {
    let Some(ref cam) = p.camera else {
        return 0.0;
    };
    let frame = [f64::from(p.scene_w), f64::from(p.scene_h)];
    let card = node.card();
    if !runs_away(p, node) {
        return camera_blur_at(cam, frame, card.middle());
    }
    let corners = card.corners();
    (corners.iter())
        .map(|corner| camera_blur_at(cam, frame, *corner))
        .fold(0.0, f64::max)
}

/// Whether one side of the layer is farther ahead of the lens than another.
fn runs_away(p: &NodePassCtx<'_>, node: &RenderNode) -> bool {
    let turned = |cam: &CameraState| cam.pan_deg.abs().max(cam.tilt_deg.abs()) > 2.0;
    node.transform.has_tilt || p.camera.as_ref().is_some_and(turned)
}

fn resolve_depth_frame(p: &NodePassCtx<'_>, node: &RenderNode) -> Option<ExternalDepthFrame> {
    let dc = node.depth_cut.as_ref()?;
    if let Some(ext) = p.external
        && let Some(frame) = ext.depth_frame(dc.media_layer_id.as_deref(), p.clip_time_of(node))
    {
        return Some(frame);
    }
    if let Some(ref mid) = dc.media_layer_id
        && let Some(frame) = p.depth_frames.get(&Some(mid.clone()))
    {
        return Some(frame.clone());
    }
    p.depth_frames.get(&None).cloned()
}

fn node_behind_camera(p: &NodePassCtx<'_>, node: &RenderNode) -> bool {
    let Some(ref cam) = p.camera else {
        return false;
    };
    let w = f64::from(p.scene_w.max(1.0));
    let h = f64::from(p.scene_h.max(1.0));
    let d = camera_focal_distance(h, cam.fov_deg);
    node.card().corners().iter().all(|[x, y, z]| {
        let vz = camera_point_depth(cam, w, h, *x, *y, *z);
        !vz.is_finite() || vz <= d * 0.02
    })
}

/// Nothing of the layer can reach the canvas, its shadows, strokes and letters past the box
/// included. A blur works on the canvas's own pixels, so it brings nothing in. Copies, effects and
/// solid bodies are not judged.
fn off_canvas(p: &NodePassCtx<'_>, node: &RenderNode) -> bool {
    let beyond = |quad: [f64; 4]| {
        let size = (p.scene_w, p.scene_h);
        let mvp = quad_mvp(node, Affine2D::IDENTITY, quad, size, p.camera.as_ref());
        let corners = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]].map(|[u, v]| {
            let at = |i: usize| mvp[0][i] * u + mvp[1][i] * v + mvp[3][i];
            [at(0), at(1), at(3)]
        });
        // One that reaches behind the eye can show anywhere.
        corners.iter().all(|c| c[2] > 1e-4)
            && [(0, -1.0), (0, 1.0), (1, -1.0), (1, 1.0)]
                .iter()
                .any(|(axis, side)| corners.iter().all(|c| c[*axis] * side > c[2]))
    };
    let (width, height) = (
        node.transform.width.max(1.0),
        node.transform.height.max(1.0),
    );
    beyond([0.0, 0.0, width, height])
        && node.effects.is_empty()
        && node.effect_preset.is_none()
        && node.material.is_none()
        && repeater_for_node(node).is_none()
        && beyond(crate::raster_cache::reach_of(node, p.raster_scale))
}

/// Renders siblings from the back to the front. With a camera on, that is by where they are in its
/// room (`ground::order_of`), each with the shadows and reflections of what stands on it.
fn render_node_list(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    nodes: &[RenderNode],
    dest: &RenderTarget,
    clip: ClipRegion,
) -> Result<(), RenderError> {
    if p.camera.is_none() {
        return nodes
            .iter()
            .try_for_each(|node| render_node_into(p, enc, node, dest, clip));
    }
    let order = ground::order_of(p, nodes);
    for &i in &order {
        let ground = &nodes[i];
        let standing: Vec<&RenderNode> = order
            .iter()
            .map(|&j| &nodes[j])
            .filter(|n| ground::stands_on(p, n, ground))
            .collect();
        if worlds::is_world(ground) {
            p.cards = worlds::cards_of(p, enc, &standing)?;
            let drawn = render_node_into(p, enc, ground, dest, clip);
            p.cards = None;
            drawn?;
        } else if standing.is_empty() {
            render_node_into(p, enc, ground, dest, clip)?;
        } else {
            ground::draw(p, enc, ground, &standing, dest, clip)?;
        }
    }
    Ok(())
}

fn collect_solo_ancestors<'a>(
    nodes: &'a [RenderNode],
    requested: &HashSet<&str>,
    allow: &mut HashSet<&'a str>,
) -> bool {
    let mut any = false;
    for node in nodes {
        let self_match = requested.contains(node.id.as_str());
        let child_match = collect_solo_ancestors(&node.children, requested, allow);
        if self_match || child_match {
            allow.insert(node.id.as_str());
            any = true;
        }
    }
    any
}

fn render_node_into(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    node: &RenderNode,
    dest: &RenderTarget,
    clip: ClipRegion,
) -> Result<(), RenderError> {
    if p.camera.is_some() && (node.flat || worlds::is_world(node)) {
        let camera = p.camera.take();
        let before = std::mem::replace(&mut p.looked, camera);
        let drawn = render_node_into(p, enc, node, dest, clip);
        p.looked = before;
        p.camera = camera;
        return drawn;
    }
    // The shot a transition brings in may itself start from nothing.
    let change = programs::change_on(node);
    if !node.visible
        || (node.opacity <= 0.0 && change.is_none())
        || matches!(node.layer_type, LayerType::Audio | LayerType::Camera)
    {
        return Ok(());
    }
    // Synthetic legacy 2D finish plates from `kino_anim::scene_finish_layers` are handled
    // directly by the GPU finish pass (`fs_finish` + pyramidal HDR bloom/halation), avoiding
    // double application and sRGB hard-light artifacts in LinearHdr mode.
    if matches!(
        node.id.as_str(),
        "kino-finish-soften"
            | "kino-finish-haze"
            | "kino-finish-lift"
            | "kino-finish-halation"
            | "kino-finish-vignette"
            | "kino-finish-grain"
    ) {
        return Ok(());
    }
    if p.hidden.contains(node.id.as_str()) || p.taken.contains(&node.id) {
        return Ok(());
    }
    if let Some(allow) = p.solo_allow
        && !allow.contains(node.id.as_str())
    {
        return Ok(());
    }
    if let Some(index) = change {
        return programs::run_change(p, enc, node, index, dest, clip);
    }
    if node.reveal.as_ref().is_some_and(|r| r.hidden) {
        return Ok(());
    }
    if !p.design
        && let Some(ref media) = node.media
        && !media.frame.visible
    {
        return Ok(());
    }

    let group = matches!(
        node.kind,
        RenderNodeKind::Group { .. } | RenderNodeKind::Component
    );
    // A shadow or a reflection (`laid`) is drawn apart from the place.
    if p.world.is_some()
        && p.camera.is_some_and(|cam| cam.laid.is_none())
        && (!group || node.lens.is_some())
    {
        return worlds::draw_hidden(p, enc, node, dest, clip);
    }

    // Group or component container
    if matches!(
        node.kind,
        RenderNodeKind::Group { .. } | RenderNodeKind::Component
    ) {
        let mut child_clip = clip;
        let mut projected_clip_radii: Option<(f64, Option<[f64; 4]>)> = None;
        if let RenderNodeKind::Group {
            radius,
            corner_radii,
            clip_content: true,
            ..
        } = node.kind
            // The picture of a nested place ends at its box by itself.
            && (node.lens.is_none() || radius > 0.0 || corner_radii.is_some())
        {
            let needs_projected_clip = clip.active
                || p.camera.is_some()
                || node.transform.has_tilt
                || node.transform.rotation.abs() > 1e-4
                || node.transform.skew_x.abs() > 1e-4
                || node.transform.skew_y.abs() > 1e-4
                || node.transform.world_z.abs() > 1e-4
                || corner_radii.is_some();
            if needs_projected_clip {
                // Use true 4x4 rotated/3D-projected alpha mask isolation (and preserve outer `clip`
                // on the final composite so nested clips intersect cleanly!).
                projected_clip_radii = Some((radius, corner_radii));
                child_clip = ClipRegion::default();
            } else {
                child_clip =
                    compute_group_clip(node, p.scene_w, p.scene_h, radius as f32, p.raster_scale);
            }
        }

        // Draw group's own visual surface if styled (fill/stroke/backgroundBlur/glass/procedural)
        let group_has_box = node.fill_enabled
            || node.stroke_width > 0.0
            || !node.strokes.is_empty()
            || node.background_blur.as_ref().is_some_and(|b| b.enabled)
            || node.glass.as_ref().is_some_and(|g| g.enabled)
            || node.procedural.is_some();
        if group_has_box {
            render_leaf_layer(p, enc, node, dest, clip)?;
        }

        let repeater = repeater_for_node(node);
        let group_dof = dof_blur_for_node(p, node);
        let group_has_depth_cut = resolve_depth_frame(p, node).is_some();
        let needs_group_iso = projected_clip_radii.is_some()
            || node.mask.is_some()
            || node.blur > 0.01
            || group_dof > 0.01
            || node.material.is_some()
            || group_has_depth_cut
            || !node.effects.is_empty()
            || node.effect_preset.is_some()
            || (node.opacity < 0.999 && (!node.children.is_empty() || repeater.is_some()))
            || (!is_normal_blend(&node.blend_mode)
                && (!node.children.is_empty() || repeater.is_some()));

        let place = match node.lens.as_ref() {
            Some(lens) => Some(draw_place(p, enc, node, lens.state)?),
            None => None,
        };

        if let Some(rep) = repeater {
            let iso_a = RenderTarget::new(
                &p.ctx.device,
                p.out_w,
                p.out_h,
                p.pool.format,
                "kino-group-repeat-iso",
            );
            clear_rt(enc, &iso_a);
            let copy_rt_tmp = RenderTarget::new(
                &p.ctx.device,
                p.out_w,
                p.out_h,
                p.pool.format,
                "kino-group-repeat-copy",
            );
            for (number, copy) in rep.copies.iter().enumerate() {
                if copy.opacity <= 0.0005 {
                    continue;
                }
                p.copies.push((node.id.clone(), number));
                let copy_world = node.transform.world_matrix.multiply(copy.matrix);
                let target_for_copy = if copy.opacity < 0.999 {
                    clear_rt(enc, &copy_rt_tmp);
                    &copy_rt_tmp
                } else {
                    &iso_a
                };
                if let Some(place) = &place {
                    lay_place(
                        p,
                        enc,
                        node,
                        place,
                        copy.matrix,
                        target_for_copy,
                        child_clip,
                    );
                } else {
                    let shifted: Vec<RenderNode> = node
                        .children
                        .iter()
                        .map(|child| retransform_node_subtree(child, copy_world))
                        .collect();
                    render_node_list(p, enc, &shifted, target_for_copy, child_clip)?;
                }
                p.copies.pop();
                if copy.opacity < 0.999 {
                    composite_quad(
                        p.ctx,
                        enc,
                        &copy_rt_tmp.view,
                        &iso_a,
                        &p.pool.alt,
                        fullscreen_quad_mvp(),
                        copy.opacity as f32,
                        "normal",
                        None,
                        ClipRegion::default(),
                        true,
                        false,
                        p.color_space,
                        p.out_w,
                        p.out_h,
                    );
                }
            }
            let clipped = if let Some((rad, cr)) = projected_clip_radii {
                apply_projected_group_clip(p, enc, node, &iso_a, rad, cr)?
            } else {
                iso_a
            };
            let finished = if needs_group_iso {
                apply_post_stack(p, enc, node, &clipped, dest)?
            } else {
                clipped
            };
            composite_quad(
                p.ctx,
                enc,
                &finished.view,
                dest,
                &p.pool.alt,
                fullscreen_quad_mvp(),
                node.opacity as f32,
                &node.blend_mode,
                node.reveal.as_ref(),
                clip,
                true,
                false,
                p.color_space,
                p.out_w,
                p.out_h,
            );
            return Ok(());
        }

        if !needs_group_iso {
            if let Some(place) = &place {
                lay_place(p, enc, node, place, Affine2D::IDENTITY, dest, child_clip);
            } else {
                render_node_list(p, enc, &node.children, dest, child_clip)?;
            }
            return Ok(());
        }

        // Render children into an isolated target, apply projected clip / blur / material /
        // effects / mask / depthCut, and composite into dest with any outer clip preserved.
        let iso_a = RenderTarget::new(
            &p.ctx.device,
            p.out_w,
            p.out_h,
            p.pool.format,
            "kino-group-iso",
        );
        clear_rt(enc, &iso_a);
        if let Some(place) = &place {
            lay_place(p, enc, node, place, Affine2D::IDENTITY, &iso_a, child_clip);
        } else {
            render_node_list(p, enc, &node.children, &iso_a, child_clip)?;
        }
        let clipped = if let Some((rad, cr)) = projected_clip_radii {
            apply_projected_group_clip(p, enc, node, &iso_a, rad, cr)?
        } else {
            iso_a
        };
        let finished = apply_post_stack(p, enc, node, &clipped, dest)?;
        let fullscreen_mvp = fullscreen_quad_mvp();
        composite_quad(
            p.ctx,
            enc,
            &finished.view,
            dest,
            &p.pool.alt,
            fullscreen_mvp,
            node.opacity as f32,
            &node.blend_mode,
            node.reveal.as_ref(),
            clip,
            true,
            false,
            p.color_space,
            p.out_w,
            p.out_h,
        );
        return Ok(());
    }

    render_leaf_layer(p, enc, node, dest, clip)
}

fn render_leaf_layer(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    node: &RenderNode,
    dest: &RenderTarget,
    clip: ClipRegion,
) -> Result<(), RenderError> {
    if node_behind_camera(p, node) || off_canvas(p, node) {
        return Ok(());
    }

    let dof_blur = dof_blur_for_node(p, node);
    let has_depth_cut = resolve_depth_frame(p, node).is_some();
    let needs_post = node.blur > 0.01
        || dof_blur > 0.01
        || node.material.is_some()
        || has_depth_cut
        || !node.effects.is_empty()
        || node.effect_preset.is_some()
        || node.mask.is_some();

    // Procedural WGSL backdrop layer path (`Layer::procedural`)
    if let Some(ref proc_spec) = node.procedural {
        let proc_rt = RenderTarget::new(
            &p.ctx.device,
            p.out_w,
            p.out_h,
            p.pool.format,
            "kino-procedural-rt",
        );
        encode_procedural_pass(
            p.ctx,
            enc,
            proc_spec,
            p.time,
            p.out_w,
            p.out_h,
            p.color_space,
            &proc_rt,
        );

        let plain_rect = matches!(
            node.kind,
            RenderNodeKind::Rectangle {
                radius,
                corner_radii: None,
            } if radius <= 0.0
        ) && node.stroke_width <= 0.0
            && node.strokes.is_empty()
            && node.shadow.is_none()
            && node.shadows.is_empty();

        let box_mvp = build_node_box_mvp(node, p.scene_w, p.scene_h, p.camera.as_ref());

        if plain_rect {
            if !needs_post {
                composite_quad(
                    p.ctx,
                    enc,
                    &proc_rt.view,
                    dest,
                    &p.pool.alt,
                    box_mvp,
                    node.opacity as f32,
                    &node.blend_mode,
                    node.reveal.as_ref(),
                    clip,
                    true,
                    false,
                    p.color_space,
                    p.out_w,
                    p.out_h,
                );
                return Ok(());
            }
            clear_rt(enc, &p.pool.scratch_a);
            composite_quad(
                p.ctx,
                enc,
                &proc_rt.view,
                &p.pool.scratch_a,
                &p.pool.alt,
                box_mvp,
                1.0,
                "normal",
                None,
                ClipRegion::default(),
                true,
                false,
                p.color_space,
                p.out_w,
                p.out_h,
            );
            let finished = apply_post_stack(p, enc, node, &p.pool.scratch_a, dest)?;
            composite_quad(
                p.ctx,
                enc,
                &finished.view,
                dest,
                &p.pool.alt,
                fullscreen_quad_mvp(),
                node.opacity as f32,
                &node.blend_mode,
                node.reveal.as_ref(),
                clip,
                true,
                false,
                p.color_space,
                p.out_w,
                p.out_h,
            );
            return Ok(());
        }

        // Shaped procedural fill: mask procedural surface by layer silhouette.
        let cached = p.raster_cache.get_or_rasterize(
            &p.ctx.device,
            &p.ctx.queue,
            node,
            p.raster_scale,
            Some(p.fonts),
            p.external,
            p.time,
        )?;
        let sil_view = cached
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let cached_geom = CachedQuadGeom {
            width: cached.width,
            height: cached.height,
            pad_x: cached.pad_x,
            pad_y: cached.pad_y,
            scale: cached.scale,
        };
        let mvp = build_layer_mvp_with_copy(
            node,
            cached_geom,
            Affine2D::IDENTITY,
            p.scene_w,
            p.scene_h,
            p.camera.as_ref(),
        );
        clear_rt(enc, &p.pool.aux_b);
        composite_quad(
            p.ctx,
            enc,
            &sil_view,
            &p.pool.aux_b,
            &p.pool.alt,
            mvp,
            1.0,
            "normal",
            None,
            ClipRegion::default(),
            cached.premultiplied,
            true,
            p.color_space,
            p.out_w,
            p.out_h,
        );
        clear_rt(enc, &p.pool.scratch_b);
        composite_quad(
            p.ctx,
            enc,
            &proc_rt.view,
            &p.pool.scratch_b,
            &p.pool.alt,
            box_mvp,
            1.0,
            "normal",
            None,
            ClipRegion::default(),
            true,
            false,
            p.color_space,
            p.out_w,
            p.out_h,
        );
        encode_mask_pass(
            p.ctx,
            enc,
            &p.pool.scratch_b.view,
            &p.pool.aux_b.view,
            &p.pool.scratch_a,
            MaskMode::Alpha,
            false,
            p.color_space,
        );
        let finished = if needs_post {
            apply_post_stack(p, enc, node, &p.pool.scratch_a, dest)?
        } else {
            let out_rt = RenderTarget::new(
                &p.ctx.device,
                p.out_w,
                p.out_h,
                p.pool.format,
                "kino-proc-masked",
            );
            copy_rt(enc, &p.pool.scratch_a, &out_rt);
            out_rt
        };
        composite_quad(
            p.ctx,
            enc,
            &finished.view,
            dest,
            &p.pool.alt,
            fullscreen_quad_mvp(),
            node.opacity as f32,
            &node.blend_mode,
            node.reveal.as_ref(),
            clip,
            true,
            false,
            p.color_space,
            p.out_w,
            p.out_h,
        );
        return Ok(());
    }

    // 1. Backdrop Blur or Liquid Glass underneath the layer's own fill/stroke
    let has_bg_blur = node
        .background_blur
        .as_ref()
        .is_some_and(|b| b.enabled && b.radius > 0.0);
    let has_glass = node.glass.as_ref().is_some_and(|g| g.enabled);

    let cached = p.raster_cache.get_or_rasterize(
        &p.ctx.device,
        &p.ctx.queue,
        node,
        p.raster_scale,
        Some(p.fonts),
        p.external,
        p.time,
    )?;
    let layer_view = cached
        .texture
        .create_view(&wgpu::TextureViewDescriptor::default());
    let cached_geom = CachedQuadGeom {
        width: cached.width,
        height: cached.height,
        pad_x: cached.pad_x,
        pad_y: cached.pad_y,
        scale: cached.scale,
    };
    let mvp = build_layer_mvp_with_copy(
        node,
        cached_geom,
        Affine2D::IDENTITY,
        p.scene_w,
        p.scene_h,
        p.camera.as_ref(),
    );
    let premul = cached.premultiplied;

    if has_bg_blur || has_glass {
        encode_backdrop_fx(p, enc, node, dest, &layer_view, mvp, premul, clip);
    }

    if let Some(rep) = repeater_for_node(node) {
        let isolate = needs_post
            || node.reveal.is_some()
            || !is_normal_blend(&node.blend_mode)
            || node.opacity < 0.999;
        if !isolate {
            for copy in &rep.copies {
                if copy.opacity <= 0.0005 {
                    continue;
                }
                let copy_mvp = build_layer_mvp_with_copy(
                    node,
                    cached_geom,
                    copy.matrix,
                    p.scene_w,
                    p.scene_h,
                    p.camera.as_ref(),
                );
                composite_quad(
                    p.ctx,
                    enc,
                    &layer_view,
                    dest,
                    &p.pool.alt,
                    copy_mvp,
                    (node.opacity * copy.opacity) as f32,
                    "normal",
                    None,
                    clip,
                    premul,
                    true,
                    p.color_space,
                    p.out_w,
                    p.out_h,
                );
            }
            return Ok(());
        }

        clear_rt(enc, &p.pool.scratch_a);
        for copy in &rep.copies {
            if copy.opacity <= 0.0005 {
                continue;
            }
            let copy_mvp = build_layer_mvp_with_copy(
                node,
                cached_geom,
                copy.matrix,
                p.scene_w,
                p.scene_h,
                p.camera.as_ref(),
            );
            composite_quad(
                p.ctx,
                enc,
                &layer_view,
                &p.pool.scratch_a,
                &p.pool.alt,
                copy_mvp,
                copy.opacity as f32,
                "normal",
                None,
                ClipRegion::default(),
                premul,
                true,
                p.color_space,
                p.out_w,
                p.out_h,
            );
        }
        let finished = if needs_post {
            apply_post_stack(p, enc, node, &p.pool.scratch_a, dest)?
        } else {
            // Composite directly from scratch_a when only reveal/blend/opacity caused isolation.
            composite_quad(
                p.ctx,
                enc,
                &p.pool.scratch_a.view,
                dest,
                &p.pool.alt,
                fullscreen_quad_mvp(),
                node.opacity as f32,
                &node.blend_mode,
                node.reveal.as_ref(),
                clip,
                true,
                false,
                p.color_space,
                p.out_w,
                p.out_h,
            );
            return Ok(());
        };
        composite_quad(
            p.ctx,
            enc,
            &finished.view,
            dest,
            &p.pool.alt,
            fullscreen_quad_mvp(),
            node.opacity as f32,
            &node.blend_mode,
            node.reveal.as_ref(),
            clip,
            true,
            false,
            p.color_space,
            p.out_w,
            p.out_h,
        );
        return Ok(());
    }

    let border = side_border(node, cached_geom, &mvp);
    if !needs_post {
        composite_quad(
            p.ctx,
            enc,
            &layer_view,
            dest,
            &p.pool.alt,
            mvp,
            node.opacity as f32,
            &node.blend_mode,
            node.reveal.as_ref(),
            ClipRegion { border, ..clip },
            premul,
            true,
            p.color_space,
            p.out_w,
            p.out_h,
        );
        return Ok(());
    }

    // Isolated leaf render -> blur/DOF/material/effects/mask/depthCut -> composite onto dest
    clear_rt(enc, &p.pool.scratch_a);
    composite_quad(
        p.ctx,
        enc,
        &layer_view,
        &p.pool.scratch_a,
        &p.pool.alt,
        mvp,
        1.0,
        "normal",
        None,
        ClipRegion {
            border,
            ..ClipRegion::default()
        },
        premul,
        true,
        p.color_space,
        p.out_w,
        p.out_h,
    );
    let finished = apply_post_stack(p, enc, node, &p.pool.scratch_a, dest)?;
    composite_quad(
        p.ctx,
        enc,
        &finished.view,
        dest,
        &p.pool.alt,
        fullscreen_quad_mvp(),
        node.opacity as f32,
        &node.blend_mode,
        node.reveal.as_ref(),
        clip,
        true,
        false,
        p.color_space,
        p.out_w,
        p.out_h,
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn encode_backdrop_fx(
    p: &NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    node: &RenderNode,
    dest: &RenderTarget,
    silhouette_view: &wgpu::TextureView,
    mvp: [[f32; 4]; 4],
    premul: bool,
    clip: ClipRegion,
) {
    // Render layer silhouette into aux_b
    clear_rt(enc, &p.pool.aux_b);
    composite_quad(
        p.ctx,
        enc,
        silhouette_view,
        &p.pool.aux_b,
        &p.pool.alt,
        mvp,
        node.opacity as f32,
        "normal",
        node.reveal.as_ref(),
        clip,
        premul,
        true,
        p.color_space,
        p.out_w,
        p.out_h,
    );

    if let Some(bg_blur) = node
        .background_blur
        .as_ref()
        .filter(|b| b.enabled && b.radius > 0.0)
    {
        let sigma = ((bg_blur.radius as f32) * p.raster_scale).clamp(0.5, MOST_BLUR);
        encode_blur_2pass(
            p.ctx,
            enc,
            &dest.view,
            &p.pool.scratch_b,
            &p.pool.aux_a,
            p.out_w,
            p.out_h,
            sigma,
            p.color_space,
        );
        // Mask blurred backdrop with silhouette and draw over dest
        encode_mask_pass(
            p.ctx,
            enc,
            &p.pool.aux_a.view,
            &p.pool.aux_b.view,
            &p.pool.scratch_b,
            MaskMode::Alpha,
            false,
            p.color_space,
        );
        composite_quad(
            p.ctx,
            enc,
            &p.pool.scratch_b.view,
            dest,
            &p.pool.alt,
            fullscreen_quad_mvp(),
            1.0,
            "normal",
            None,
            ClipRegion::default(),
            true,
            false,
            p.color_space,
            p.out_w,
            p.out_h,
        );
    }

    if let Some(glass) = node.glass.as_ref().filter(|g| g.enabled) {
        let frost = (glass.frost as f32 / 100.0).clamp(0.0, 1.0);
        let backdrop_view = if frost > 0.01 {
            let sigma = (frost * 12.0 * p.raster_scale).clamp(0.5, 24.0);
            encode_blur_2pass(
                p.ctx,
                enc,
                &dest.view,
                &p.pool.scratch_b,
                &p.pool.aux_a,
                p.out_w,
                p.out_h,
                sigma,
                p.color_space,
            );
            &p.pool.aux_a.view
        } else {
            copy_rt(enc, dest, &p.pool.aux_a);
            &p.pool.aux_a.view
        };

        let bounds = node_bounds_uv(node, p.scene_w, p.scene_h);
        let u = GlassUniforms {
            p0: [
                (glass.refraction as f32 / 100.0).clamp(0.0, 1.0),
                (glass.depth as f32 / 100.0).clamp(0.0, 1.0),
                (glass.dispersion as f32 / 100.0).clamp(0.0, 1.0),
                (frost * 0.18).clamp(0.0, 0.2),
            ],
            p1: [
                (glass.light_intensity as f32 / 100.0).clamp(0.0, 2.0),
                (glass.light_angle as f32).to_radians(),
                1.0 / p.out_w.max(1) as f32,
                1.0 / p.out_h.max(1) as f32,
            ],
            bounds,
        };
        let ubuf = create_uniform_buf(&p.ctx.device, &p.ctx.queue, &u, "glass-u");
        let bg = p.ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("glass-bg"),
            layout: &p.ctx.glass_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: ubuf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(backdrop_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&p.pool.aux_b.view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&p.ctx.linear_sampler),
                },
            ],
        });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("glass-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &p.pool.alt.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&p.ctx.pipes(p.color_space).glass_pipeline);
            pass.set_bind_group(0, &bg, &[]);
            pass.draw(0..3, 0..1);
        }
        copy_rt(enc, &p.pool.alt, dest);
    }
}

fn find_node_by_id<'a>(nodes: &'a [RenderNode], id: &str) -> Option<&'a RenderNode> {
    for node in nodes {
        if node.id == id {
            return Some(node);
        }
        if let Some(found) = find_node_by_id(&node.children, id) {
            return Some(found);
        }
    }
    None
}

/// Applies layer Gaussian blur + camera DOF blur, stylized 3D/surface materials,
/// all evaluated effects + effectPreset, mask, and monocular Depth Cut, returning
/// an owned `RenderTarget` holding the processed premultiplied RGBA output.
fn apply_post_stack(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    node: &RenderNode,
    input: &RenderTarget,
    backdrop_dest: &RenderTarget,
) -> Result<RenderTarget, RenderError> {
    let fmt = p.pool.format;
    let is_hdr_flag = if p.color_space == ColorSpace::LinearHdr {
        1.0
    } else {
        0.0
    };
    let mut cur = RenderTarget::new(&p.ctx.device, p.out_w, p.out_h, fmt, "kino-post-a");
    let mut nxt = RenderTarget::new(&p.ctx.device, p.out_w, p.out_h, fmt, "kino-post-b");
    copy_rt(enc, input, &cur);

    // 1. Stylized 3D/surface material (`extrude`, `chrome`, `glass`, `ink-bleed`)
    if let Some(ref mat_spec) = node.material {
        let backdrop_view = if mat_spec.kind == LayerMaterialKind::Glass {
            copy_rt(enc, backdrop_dest, &p.pool.alt);
            &p.pool.alt.view
        } else {
            &p.ctx.dummy_2d.view
        };
        encode_material_pass(
            p.ctx,
            enc,
            mat_spec,
            &cur.view,
            backdrop_view,
            &nxt,
            p.out_w,
            p.out_h,
            p.raster_scale,
            p.color_space,
        );
        std::mem::swap(&mut cur, &mut nxt);
    }

    // 2. Layer blur + automatic focus-distance Circle-of-Confusion DOF blur
    // A card that runs away from the lens is not blurred the same all over.
    let lens = runs_away(p, node).then(|| ground::lens_on(p, node));
    let lens = lens.flatten();
    if let Some(uniforms) = &lens {
        let ctx = p.ctx;
        let sharp = programs::store(p).with_mips(&ctx.device, &ctx.queue, enc, &cur, fmt);
        let target = (&nxt.view, fmt);
        ground::passes(p).run(&ctx.device, enc, "fs_lens", uniforms, &sharp, target);
        std::mem::swap(&mut cur, &mut nxt);
    }
    let focus = if lens.is_some() {
        0.0
    } else {
        dof_blur_for_node(p, node)
    };
    let effective_blur = node.blur + focus;
    if effective_blur > 0.01 {
        let sigma = ((effective_blur as f32) * p.raster_scale).clamp(0.5, MOST_BLUR);
        encode_blur_2pass(
            p.ctx,
            enc,
            &cur.view,
            &p.pool.aux_a,
            &nxt,
            p.out_w,
            p.out_h,
            sigma,
            p.color_space,
        );
        std::mem::swap(&mut cur, &mut nxt);
    }

    // 2. Collect all effects + optional effectPreset
    let mut all_fx: Vec<EvaluatedEffect> = node.effects.clone();
    if let Some(preset_val) = &node.effect_preset
        && let Some(ev) = preset_value_to_evaluated(preset_val, p.time)
    {
        all_fx.push(ev);
    }

    let node_uv = node_bounds_uv(node, p.scene_w, p.scene_h);
    let node_px_w = ((node.transform.width.max(1.0) as f32) * p.raster_scale)
        .round()
        .clamp(1.0, p.out_w as f32) as u32;
    let node_px_h = ((node.transform.height.max(1.0) as f32) * p.raster_scale)
        .round()
        .clamp(1.0, p.out_h as f32) as u32;

    for fx in &all_fx {
        if let Some(call) = &fx.program {
            programs::run(p, enc, node, (fx, call), &cur, backdrop_dest, &nxt)
                .map_err(|e| programs::with_effect(e, fx))?;
            std::mem::swap(&mut cur, &mut nxt);
            continue;
        }
        let is_cpu_particle = matches!(fx.effect.as_str(), "snow" | "dust" | "rain" | "streaks");
        let mut compiled = if is_cpu_particle {
            compile_effect(fx, node_px_w, node_px_h)
        } else {
            compile_effect(fx, p.out_w, p.out_h)
        };
        compiled.uniforms.meta[3] = is_hdr_flag;
        compiled.uniforms.box_uv = node_uv;
        remap_effect_center_to_canvas(&mut compiled.uniforms, node_uv);
        match compiled.aux {
            EffectAuxPlan::ParticlesOverlay {
                rgba,
                width,
                height,
                additive,
            } => {
                let ptex =
                    upload_rgba_tex(&p.ctx.device, &p.ctx.queue, width, height, &rgba, "fx-part");
                let pview = ptex.create_view(&wgpu::TextureViewDescriptor::default());
                let mode = if additive { "add" } else { "normal" };
                let box_mvp = build_node_box_mvp(node, p.scene_w, p.scene_h, p.camera.as_ref());
                composite_quad(
                    p.ctx,
                    enc,
                    &pview,
                    &cur,
                    &p.pool.alt,
                    box_mvp,
                    compiled.uniforms.header[1],
                    mode,
                    None,
                    ClipRegion::default(),
                    true,
                    true,
                    p.color_space,
                    p.out_w,
                    p.out_h,
                );
                continue;
            }
            EffectAuxPlan::BlurSource { sigma_px, passes } => {
                let sigma = (sigma_px * p.raster_scale).clamp(0.5, MOST_BLUR);
                copy_rt(enc, &cur, &p.pool.aux_a);
                for _ in 0..passes.clamp(1, 4) {
                    encode_blur_2pass(
                        p.ctx,
                        enc,
                        &p.pool.aux_a.view,
                        &p.pool.aux_b,
                        &p.pool.scratch_b,
                        p.out_w,
                        p.out_h,
                        sigma,
                        p.color_space,
                    );
                    copy_rt(enc, &p.pool.scratch_b, &p.pool.aux_a);
                }
                let lut_view = p
                    .lut_cache
                    .get_or_upload(&p.ctx.device, &p.ctx.queue, "identity")
                    .view
                    .clone();
                encode_effect_pass(
                    p.ctx,
                    enc,
                    &compiled.uniforms,
                    &cur.view,
                    &p.pool.aux_a.view,
                    &lut_view,
                    &nxt,
                    p.color_space,
                );
                std::mem::swap(&mut cur, &mut nxt);
            }
            EffectAuxPlan::CurvesLut256(rgba) => {
                let ctex = upload_rgba_tex(&p.ctx.device, &p.ctx.queue, 256, 1, &rgba, "fx-curves");
                let cview = ctex.create_view(&wgpu::TextureViewDescriptor::default());
                let lut_view = p
                    .lut_cache
                    .get_or_upload(&p.ctx.device, &p.ctx.queue, "identity")
                    .view
                    .clone();
                encode_effect_pass(
                    p.ctx,
                    enc,
                    &compiled.uniforms,
                    &cur.view,
                    &cview,
                    &lut_view,
                    &nxt,
                    p.color_space,
                );
                std::mem::swap(&mut cur, &mut nxt);
            }
            EffectAuxPlan::FieldGrid { size, rgba } => {
                let ftex =
                    upload_rgba_tex(&p.ctx.device, &p.ctx.queue, size, size, &rgba, "fx-field");
                let fview = ftex.create_view(&wgpu::TextureViewDescriptor::default());
                let lut_view = p
                    .lut_cache
                    .get_or_upload(&p.ctx.device, &p.ctx.queue, "identity")
                    .view
                    .clone();
                encode_effect_pass(
                    p.ctx,
                    enc,
                    &compiled.uniforms,
                    &cur.view,
                    &fview,
                    &lut_view,
                    &nxt,
                    p.color_space,
                );
                std::mem::swap(&mut cur, &mut nxt);
            }
            EffectAuxPlan::Lut3dKey(key) => {
                let lut = p.lut_cache.get_or_upload(&p.ctx.device, &p.ctx.queue, &key);
                compiled.uniforms.p0[1] = lut.size as f32;
                compiled.uniforms.lut_domain_min =
                    [lut.domain_min[0], lut.domain_min[1], lut.domain_min[2], 0.0];
                compiled.uniforms.lut_domain_max =
                    [lut.domain_max[0], lut.domain_max[1], lut.domain_max[2], 1.0];
                let lut_view = lut.view.clone();
                encode_effect_pass(
                    p.ctx,
                    enc,
                    &compiled.uniforms,
                    &cur.view,
                    &p.ctx.dummy_2d.view,
                    &lut_view,
                    &nxt,
                    p.color_space,
                );
                std::mem::swap(&mut cur, &mut nxt);
            }
            EffectAuxPlan::EchoTrail {
                count,
                every_s,
                decay,
                mode,
                tint,
            } => {
                if p.in_echo_sample {
                    continue;
                }
                let lut_view = p
                    .lut_cache
                    .get_or_upload(&p.ctx.device, &p.ctx.queue, "identity")
                    .view
                    .clone();
                if let Some(shot) = p.shot {
                    // Echoes follow the motion, so they stand still with it.
                    let now = node.bent.map_or(p.time, |bent| bent.time);
                    // Real multi-frame temporal echo trail buffer honoring count & every_s
                    let mut trail_a = RenderTarget::new(
                        &p.ctx.device,
                        p.out_w,
                        p.out_h,
                        fmt,
                        "kino-echo-trail-a",
                    );
                    let mut trail_b = RenderTarget::new(
                        &p.ctx.device,
                        p.out_w,
                        p.out_h,
                        fmt,
                        "kino-echo-trail-b",
                    );
                    let sample_rt =
                        RenderTarget::new(&p.ctx.device, p.out_w, p.out_h, fmt, "kino-echo-sample");
                    clear_rt(enc, &trail_a);

                    let mut has_any_ghost = false;
                    for k in (1..=count).rev() {
                        let past_t = now - f64::from(k) * every_s;
                        if past_t < -1e-6 {
                            continue;
                        }
                        let sample_t = past_t.max(0.0);
                        let past_tree = shot.written(sample_t, p.opts, p.fonts)?;
                        let Some(found) = find_node_by_id(&past_tree.nodes, &node.id) else {
                            continue;
                        };
                        if !found.visible || found.opacity <= 0.0005 {
                            continue;
                        }
                        let mut ghost = found.clone();
                        ghost.effects.retain(|e| e.effect != "echo");
                        ghost.blend_mode = "normal".to_string();
                        ghost.opacity = (ghost.opacity / node.opacity.max(1e-4)).clamp(0.0, 1.0);

                        clear_rt(enc, &sample_rt);
                        let prev_time = p.time;
                        let prev_echo_flag = p.in_echo_sample;
                        p.time = sample_t;
                        p.in_echo_sample = true;
                        let prev_written = std::mem::replace(&mut p.written, true);
                        let render_res =
                            render_node_into(p, enc, &ghost, &sample_rt, ClipRegion::default());
                        p.time = prev_time;
                        p.written = prev_written;
                        p.in_echo_sample = prev_echo_flag;
                        render_res?;

                        let ghost_weight = decay.powi(k as i32).clamp(0.0, 1.0);
                        let combine_u = EffectUniforms {
                            header: [87.0, 1.0, p.time as f32, 1.0],
                            meta: [p.out_w as f32, p.out_h as f32, 0.0, is_hdr_flag],
                            p0: [ghost_weight, mode as f32, 0.0, 0.0],
                            c0: tint,
                            ..EffectUniforms::default()
                        };
                        encode_effect_pass(
                            p.ctx,
                            enc,
                            &combine_u,
                            &trail_a.view,
                            &sample_rt.view,
                            &lut_view,
                            &trail_b,
                            p.color_space,
                        );
                        std::mem::swap(&mut trail_a, &mut trail_b);
                        has_any_ghost = true;
                    }

                    if has_any_ghost {
                        let mut final_u = compiled.uniforms;
                        // Ghost decay^k and tint are already applied per lagged sample.
                        final_u.p0[0] = 1.0;
                        final_u.c0 = [1.0, 1.0, 1.0, 1.0];
                        encode_effect_pass(
                            p.ctx,
                            enc,
                            &final_u,
                            &cur.view,
                            &trail_a.view,
                            &lut_view,
                            &nxt,
                            p.color_space,
                        );
                        std::mem::swap(&mut cur, &mut nxt);
                    }
                } else {
                    // Fallback when rendering a standalone RenderTree without Document history.
                    encode_blur_2pass(
                        p.ctx,
                        enc,
                        &cur.view,
                        &p.pool.aux_b,
                        &p.pool.aux_a,
                        p.out_w,
                        p.out_h,
                        (6.0 * p.raster_scale).clamp(1.0, 24.0),
                        p.color_space,
                    );
                    encode_effect_pass(
                        p.ctx,
                        enc,
                        &compiled.uniforms,
                        &cur.view,
                        &p.pool.aux_a.view,
                        &lut_view,
                        &nxt,
                        p.color_space,
                    );
                    std::mem::swap(&mut cur, &mut nxt);
                }
            }
            EffectAuxPlan::None => {
                let lut_view = p
                    .lut_cache
                    .get_or_upload(&p.ctx.device, &p.ctx.queue, "identity")
                    .view
                    .clone();
                encode_effect_pass(
                    p.ctx,
                    enc,
                    &compiled.uniforms,
                    &cur.view,
                    &p.ctx.dummy_2d.view,
                    &lut_view,
                    &nxt,
                    p.color_space,
                );
                std::mem::swap(&mut cur, &mut nxt);
            }
        }
    }

    // 3. Mask pass
    if let Some(mask) = &node.mask {
        let mask_rt = RenderTarget::new(&p.ctx.device, p.out_w, p.out_h, fmt, "kino-mask-rt");
        clear_rt(enc, &mask_rt);
        render_node_into(p, enc, &mask.mask_node, &mask_rt, ClipRegion::default())?;
        encode_mask_pass(
            p.ctx,
            enc,
            &cur.view,
            &mask_rt.view,
            &nxt,
            mask.mode,
            mask.invert,
            p.color_space,
        );
        std::mem::swap(&mut cur, &mut nxt);
    }

    // 4. Monocular Depth Cut occlusion & depth-driven DOF (`ExternalDepthFrame`)
    if let (Some(dc), Some(depth_frame)) = (&node.depth_cut, resolve_depth_frame(p, node))
        && depth_frame.width > 0
        && depth_frame.height > 0
        && depth_frame.values.len() >= (depth_frame.width as usize * depth_frame.height as usize)
    {
        let depth_tex = upload_depth_tex(&p.ctx.device, &p.ctx.queue, &depth_frame);
        let depth_view = depth_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let blur_rt;
        let blur_view = if dc.dof_from_depth > 0.001 {
            let sigma = ((dc.dof_from_depth as f32) * 14.0 * p.raster_scale).clamp(0.75, 28.0);
            blur_rt = RenderTarget::new(&p.ctx.device, p.out_w, p.out_h, fmt, "kino-depth-dof");
            encode_blur_2pass(
                p.ctx,
                enc,
                &cur.view,
                &p.pool.aux_a,
                &blur_rt,
                p.out_w,
                p.out_h,
                sigma,
                p.color_space,
            );
            &blur_rt.view
        } else {
            &cur.view
        };
        encode_depth_cut_pass(
            p.ctx,
            enc,
            dc,
            &cur.view,
            blur_view,
            &depth_view,
            &nxt,
            p.color_space,
        );
        std::mem::swap(&mut cur, &mut nxt);
    }

    Ok(cur)
}

/// Clips an isolated group render target against the group's exact 4x4 rotated/3D-projected
/// rounded-rectangle silhouette (supporting nested rotated & 3D-camera clip masks).
fn apply_projected_group_clip(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    node: &RenderNode,
    group_rt: &RenderTarget,
    radius: f64,
    corner_radii: Option<[f64; 4]>,
) -> Result<RenderTarget, RenderError> {
    let mut sil_node = node.clone();
    sil_node.id = format!("{}__clip_silhouette", node.id);
    sil_node.fill = Paint::Solid("#ffffff".to_string());
    sil_node.fill_enabled = true;
    sil_node.stroke_width = 0.0;
    sil_node.strokes.clear();
    sil_node.shadow = None;
    sil_node.shadows.clear();
    sil_node.blur = 0.0;
    sil_node.background_blur = None;
    sil_node.glass = None;
    sil_node.effects.clear();
    sil_node.effect_preset = None;
    sil_node.mask = None;
    sil_node.material = None;
    sil_node.procedural = None;
    sil_node.depth_cut = None;
    sil_node.kind = RenderNodeKind::Rectangle {
        radius,
        corner_radii,
    };
    let cached = p.raster_cache.get_or_rasterize(
        &p.ctx.device,
        &p.ctx.queue,
        &sil_node,
        p.raster_scale,
        Some(p.fonts),
        None,
        p.time,
    )?;
    let sil_view = cached
        .texture
        .create_view(&wgpu::TextureViewDescriptor::default());
    let cached_geom = CachedQuadGeom {
        width: cached.width,
        height: cached.height,
        pad_x: cached.pad_x,
        pad_y: cached.pad_y,
        scale: cached.scale,
    };
    let mvp = build_layer_mvp_with_copy(
        &sil_node,
        cached_geom,
        Affine2D::IDENTITY,
        p.scene_w,
        p.scene_h,
        p.camera.as_ref(),
    );
    let mask_rt = RenderTarget::new(
        &p.ctx.device,
        p.out_w,
        p.out_h,
        p.pool.format,
        "kino-proj-clip-mask",
    );
    clear_rt(enc, &mask_rt);
    composite_quad(
        p.ctx,
        enc,
        &sil_view,
        &mask_rt,
        &p.pool.alt,
        mvp,
        1.0,
        "normal",
        None,
        ClipRegion::default(),
        cached.premultiplied,
        true,
        p.color_space,
        p.out_w,
        p.out_h,
    );
    let out_rt = RenderTarget::new(
        &p.ctx.device,
        p.out_w,
        p.out_h,
        p.pool.format,
        "kino-proj-clip-out",
    );
    encode_mask_pass(
        p.ctx,
        enc,
        &group_rt.view,
        &mask_rt.view,
        &out_rt,
        MaskMode::Alpha,
        false,
        p.color_space,
    );
    Ok(out_rt)
}

#[allow(clippy::too_many_arguments)]
fn encode_material_pass(
    ctx: &GpuContext,
    enc: &mut wgpu::CommandEncoder,
    spec: &LayerMaterialSpec,
    src_view: &wgpu::TextureView,
    backdrop_view: &wgpu::TextureView,
    dest: &RenderTarget,
    out_w: u32,
    out_h: u32,
    raster_scale: f32,
    color_space: ColorSpace,
) {
    let kind_id = match spec.kind {
        LayerMaterialKind::Extrude => 0.0,
        LayerMaterialKind::Chrome => 1.0,
        LayerMaterialKind::Glass => 2.0,
        LayerMaterialKind::InkBleed => 3.0,
    };
    let tint = if let Some(ref hex) = spec.tint {
        let c = parse_css_color(hex);
        [c[0], c[1], c[2], 1.0]
    } else {
        [1.0, 1.0, 1.0, 0.0]
    };
    let u = MaterialUniforms {
        p0: [
            kind_id,
            spec.depth_px.clamp(0.0, 200.0) as f32,
            spec.bevel_px.clamp(0.0, 64.0) as f32,
            (spec.light_angle_deg as f32).to_radians(),
        ],
        p1: [
            spec.roughness.clamp(0.0, 1.0) as f32,
            spec.metallic.clamp(0.0, 1.0) as f32,
            spec.refraction.clamp(0.0, 1.0) as f32,
            spec.intensity.clamp(0.0, 2.0) as f32,
        ],
        tint,
        viewport: [
            1.0 / out_w.max(1) as f32,
            1.0 / out_h.max(1) as f32,
            raster_scale.clamp(0.1, 4.0),
            if color_space == ColorSpace::LinearHdr {
                1.0
            } else {
                0.0
            },
        ],
    };
    let ubuf = create_uniform_buf(&ctx.device, &ctx.queue, &u, "material-u");
    let bg = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("material-bg"),
        layout: &ctx.material_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: ubuf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(src_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(backdrop_view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::Sampler(&ctx.linear_sampler),
            },
        ],
    });
    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("material-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &dest.view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&ctx.pipes(color_space).material_pipeline);
    pass.set_bind_group(0, &bg, &[]);
    pass.draw(0..3, 0..1);
}

#[allow(clippy::too_many_arguments)]
fn encode_procedural_pass(
    ctx: &GpuContext,
    enc: &mut wgpu::CommandEncoder,
    spec: &ProceduralBackdropSpec,
    time: f64,
    out_w: u32,
    out_h: u32,
    color_space: ColorSpace,
    dest: &RenderTarget,
) {
    let preset_id = match spec.preset {
        ProceduralBackdropPreset::LiquidMetal => 0.0,
        ProceduralBackdropPreset::OpticalCaustics => 1.0,
        ProceduralBackdropPreset::KineticHalftone => 2.0,
        ProceduralBackdropPreset::VolumetricHaze => 3.0,
        ProceduralBackdropPreset::ChromaticRibbon => 4.0,
    };
    let ca = parse_css_color(&spec.color_a);
    let cb = parse_css_color(&spec.color_b);
    let cc = if let Some(ref c) = spec.color_c {
        parse_css_color(c)
    } else {
        [
            (cb[0] * 1.25 + 0.15).min(1.0),
            (cb[1] * 1.25 + 0.15).min(1.0),
            (cb[2] * 1.25 + 0.15).min(1.0),
            1.0,
        ]
    };
    let u = ProceduralUniforms {
        color_a: ca,
        color_b: cb,
        color_c: cc,
        p0: [
            preset_id,
            (time * spec.speed.clamp(0.0, 10.0)) as f32,
            spec.scale.clamp(0.05, 20.0) as f32,
            spec.detail.clamp(0.0, 1.0) as f32,
        ],
        p1: [
            spec.contrast.clamp(0.0, 4.0) as f32,
            (spec.seed % 10_000) as f32,
            spec.intensity.clamp(0.0, 2.0) as f32,
            if color_space == ColorSpace::LinearHdr {
                1.0
            } else {
                0.0
            },
        ],
        viewport: [
            out_w.max(1) as f32,
            out_h.max(1) as f32,
            out_w.max(1) as f32 / out_h.max(1) as f32,
            0.0,
        ],
    };
    let ubuf = create_uniform_buf(&ctx.device, &ctx.queue, &u, "procedural-u");
    let bg = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("procedural-bg"),
        layout: &ctx.procedural_bgl,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: ubuf.as_entire_binding(),
        }],
    });
    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("procedural-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &dest.view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&ctx.pipes(color_space).procedural_pipeline);
    pass.set_bind_group(0, &bg, &[]);
    pass.draw(0..3, 0..1);
}

fn upload_depth_tex(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    frame: &ExternalDepthFrame,
) -> wgpu::Texture {
    let w = frame.width.max(1);
    let h = frame.height.max(1);
    let count = (w as usize) * (h as usize);
    // Half floats: with 8 bits a slope would turn into steps, and `facing` into stripes.
    let mut bytes = Vec::with_capacity(count * 2);
    for &v in frame.values.iter().take(count) {
        let clamped = if v.is_finite() {
            v.clamp(0.0, 1.0)
        } else {
            1.0
        };
        bytes.extend_from_slice(&half::f16::from_f32(clamped).to_le_bytes());
    }
    let far = half::f16::ONE.to_le_bytes();
    while bytes.len() < count * 2 {
        bytes.extend_from_slice(&far);
    }
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("kino-depth-sidecar"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R16Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w * 2),
            rows_per_image: Some(h),
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    tex
}

#[allow(clippy::too_many_arguments)]
fn encode_depth_cut_pass(
    ctx: &GpuContext,
    enc: &mut wgpu::CommandEncoder,
    spec: &DepthCutSpec,
    src_view: &wgpu::TextureView,
    blur_view: &wgpu::TextureView,
    depth_view: &wgpu::TextureView,
    dest: &RenderTarget,
    color_space: ColorSpace,
) {
    let u = DepthCutUniforms {
        params: [
            spec.z_threshold.clamp(0.0, 1.0) as f32,
            spec.feather.clamp(0.0, 1.0) as f32,
            if spec.invert { 1.0 } else { 0.0 },
            spec.dof_from_depth.clamp(0.0, 1.0) as f32,
        ],
    };
    let ubuf = create_uniform_buf(&ctx.device, &ctx.queue, &u, "depth-cut-u");
    let bg = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("depth-cut-bg"),
        layout: &ctx.depth_cut_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: ubuf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(src_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(blur_view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(depth_view),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::Sampler(&ctx.linear_sampler),
            },
        ],
    });
    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("depth-cut-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &dest.view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&ctx.pipes(color_space).depth_cut_pipeline);
    pass.set_bind_group(0, &bg, &[]);
    pass.draw(0..3, 0..1);
}

#[allow(clippy::too_many_arguments)]
fn composite_quad(
    ctx: &GpuContext,
    enc: &mut wgpu::CommandEncoder,
    src_view: &wgpu::TextureView,
    dest: &RenderTarget,
    backdrop_tmp: &RenderTarget,
    mvp: [[f32; 4]; 4],
    opacity: f32,
    blend_mode: &str,
    reveal: Option<&kino_anim::RenderReveal>,
    clip: ClipRegion,
    premultiplied: bool,
    src_is_srgb: bool,
    color_space: ColorSpace,
    out_w: u32,
    out_h: u32,
) {
    let blend_id = blend_mode_to_id(blend_mode);
    let rev = reveal_uniform_params(reveal, out_w, out_h);
    let is_hdr = color_space == ColorSpace::LinearHdr;
    let u = LayerUniforms {
        mvp,
        params0: [
            opacity.clamp(0.0, 1.0),
            blend_id as f32,
            rev.mode,
            rev.progress,
        ],
        params1: [
            rev.angle_rad,
            rev.softness,
            rev.invert,
            if premultiplied { 1.0 } else { 0.0 },
        ],
        clip_rect: clip.rect_uv,
        clip_params: [
            clip.radius_px,
            if clip.active { 1.0 } else { 0.0 },
            out_w.max(1) as f32,
            out_h.max(1) as f32,
        ],
        reveal_geom: rev.geom,
        reveal_edge_color: rev.edge_color,
        color_flags: [
            if is_hdr && src_is_srgb { 1.0 } else { 0.0 },
            if is_hdr { 1.0 } else { 0.0 },
            clip.border[0],
            clip.border[1],
        ],
    };
    let ubuf = create_uniform_buf(&ctx.device, &ctx.queue, &u, "layer-u");

    let pipes = ctx.pipes(color_space);
    let (pipeline, backdrop_view) = if blend_id == 0 {
        (&pipes.layer_normal_pipeline, &ctx.dummy_2d.view)
    } else if blend_id == 1 {
        (&pipes.layer_add_pipeline, &ctx.dummy_2d.view)
    } else {
        copy_rt(enc, dest, backdrop_tmp);
        // For Porter-Duff modes where sa == 0 outside the quad yields transparent (0,0,0,0),
        // clear dest before drawing the quad so the full canvas matches exact Porter-Duff math.
        if matches!(blend_id, 17 | 18 | 21 | 23) {
            clear_rt(enc, dest);
        }
        (&pipes.layer_blend_pipeline, &backdrop_tmp.view)
    };

    let bg = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("layer-bg"),
        layout: &ctx.layer_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: ubuf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(src_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(backdrop_view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::Sampler(&ctx.linear_sampler),
            },
        ],
    });

    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("layer-quad-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &dest.view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, &bg, &[]);
    pass.draw(0..6, 0..1);
}

/// The widest blur, in canvas pixels.
const MOST_BLUR: f32 = 256.0;

#[allow(clippy::too_many_arguments)]
fn encode_blur_2pass(
    ctx: &GpuContext,
    enc: &mut wgpu::CommandEncoder,
    src_view: &wgpu::TextureView,
    tmp: &RenderTarget,
    dst: &RenderTarget,
    width: u32,
    height: u32,
    sigma: f32,
    color_space: ColorSpace,
) {
    // A wide blur is made of two narrower ones, or its samples would lie too far apart.
    let rounds = if sigma > 40.0 { 2 } else { 1 };
    let sigma = sigma / (rounds as f32).sqrt();
    let taps = (sigma * 2.5).ceil().clamp(1.0, 64.0);
    let apart = (sigma * 2.5 / taps).max(1.0);
    let across = BlurUniforms {
        params: [apart / width.max(1) as f32, 0.0, sigma / apart, taps],
    };
    let down = BlurUniforms {
        params: [0.0, apart / height.max(1) as f32, sigma / apart, taps],
    };
    for round in 0..rounds {
        let from = if round == 0 { src_view } else { &dst.view };
        encode_blur_1pass(ctx, enc, from, &tmp.view, &across, color_space);
        encode_blur_1pass(ctx, enc, &tmp.view, &dst.view, &down, color_space);
    }
}

fn encode_blur_1pass(
    ctx: &GpuContext,
    enc: &mut wgpu::CommandEncoder,
    src_view: &wgpu::TextureView,
    dst_view: &wgpu::TextureView,
    u: &BlurUniforms,
    color_space: ColorSpace,
) {
    let ubuf = create_uniform_buf(&ctx.device, &ctx.queue, u, "blur-u");
    let bg = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("blur-bg"),
        layout: &ctx.blur_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: ubuf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(src_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(&ctx.linear_sampler),
            },
        ],
    });
    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("blur-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: dst_view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&ctx.pipes(color_space).blur_pipeline);
    pass.set_bind_group(0, &bg, &[]);
    pass.draw(0..3, 0..1);
}

#[allow(clippy::too_many_arguments)]
fn encode_mask_pass(
    ctx: &GpuContext,
    enc: &mut wgpu::CommandEncoder,
    content_view: &wgpu::TextureView,
    mask_view: &wgpu::TextureView,
    dst: &RenderTarget,
    mode: MaskMode,
    invert: bool,
    color_space: ColorSpace,
) {
    let u = MaskUniforms {
        params: [
            match mode {
                MaskMode::Alpha => 0.0,
                MaskMode::Luminance => 1.0,
            },
            if invert { 1.0 } else { 0.0 },
            0.0,
            0.0,
        ],
    };
    let ubuf = create_uniform_buf(&ctx.device, &ctx.queue, &u, "mask-u");
    let bg = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("mask-bg"),
        layout: &ctx.mask_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: ubuf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(content_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(mask_view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::Sampler(&ctx.linear_sampler),
            },
        ],
    });
    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("mask-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &dst.view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&ctx.pipes(color_space).mask_pipeline);
    pass.set_bind_group(0, &bg, &[]);
    pass.draw(0..3, 0..1);
}

#[allow(clippy::too_many_arguments)]
fn encode_effect_pass(
    ctx: &GpuContext,
    enc: &mut wgpu::CommandEncoder,
    u: &crate::effects_gpu::EffectUniforms,
    src_view: &wgpu::TextureView,
    aux_view: &wgpu::TextureView,
    lut3d_view: &wgpu::TextureView,
    dst: &RenderTarget,
    color_space: ColorSpace,
) {
    let ubuf = create_uniform_buf(&ctx.device, &ctx.queue, u, "fx-u");
    let bg = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("fx-bg"),
        layout: &ctx.effect_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: ubuf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(src_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(aux_view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(lut3d_view),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::Sampler(&ctx.linear_sampler),
            },
        ],
    });
    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("fx-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &dst.view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&ctx.pipes(color_space).effect_pipeline);
    pass.set_bind_group(0, &bg, &[]);
    pass.draw(0..3, 0..1);
}

#[allow(clippy::too_many_arguments)]
fn encode_background_pass(
    ctx: &GpuContext,
    enc: &mut wgpu::CommandEncoder,
    dst_view: &wgpu::TextureView,
    tree: &RenderTree,
    width: u32,
    height: u32,
    opts: &RenderFrameOptions,
    color_space: ColorSpace,
) {
    if opts.transparent_background {
        let _pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("bg-clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: dst_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        return;
    }

    let hdr_flag = if color_space == ColorSpace::LinearHdr {
        1.0
    } else {
        0.0
    };
    let mut bg_u = if let Some(ref css) = opts.background_override {
        BgUniforms {
            color0: parse_css_color(css),
            color1: [0.0; 4],
            color2: [0.0; 4],
            grad: [0.0, 0.0, 2.0, 0.5],
            viewport: [width as f32, height as f32, 0.0, hdr_flag],
        }
    } else {
        paint_to_bg_uniforms(tree.background.as_ref(), width, height)
    };
    bg_u.viewport[3] = hdr_flag;

    let ubuf = create_uniform_buf(&ctx.device, &ctx.queue, &bg_u, "bg-u");
    let bg = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("bg-bg"),
        layout: &ctx.bg_bgl,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: ubuf.as_entire_binding(),
        }],
    });
    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("bg-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: dst_view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&ctx.pipes(color_space).bg_pipeline);
    pass.set_bind_group(0, &bg, &[]);
    pass.draw(0..3, 0..1);
}

fn paint_to_bg_uniforms(paint: Option<&Paint>, width: u32, height: u32) -> BgUniforms {
    let vp = [width as f32, height as f32, 0.0, 0.0];
    match paint {
        None => BgUniforms {
            color0: [0.0, 0.0, 0.0, 1.0],
            color1: [0.0; 4],
            color2: [0.0; 4],
            grad: [0.0, 0.0, 2.0, 0.5],
            viewport: vp,
        },
        Some(Paint::Solid(css)) => BgUniforms {
            color0: parse_css_color(css),
            color1: [0.0; 4],
            color2: [0.0; 4],
            grad: [0.0, 0.0, 2.0, 0.5],
            viewport: vp,
        },
        Some(Paint::Gradient(g)) => {
            if g.stops.is_empty() {
                return paint_to_bg_uniforms(None, width, height);
            }
            let c0 = parse_css_color(&g.stops[0].color);
            if g.stops.len() == 1 {
                return BgUniforms {
                    color0: c0,
                    color1: c0,
                    color2: c0,
                    grad: [0.0, 0.0, 2.0, 0.5],
                    viewport: vp,
                };
            }
            let kind = match g.kind {
                GradientType::Linear => 1.0,
                GradientType::Radial | GradientType::Conic => 2.0,
            };
            let angle_rad = (g.angle as f32).to_radians();
            if g.stops.len() >= 3 {
                let mid_idx = g.stops.len() / 2;
                let c1 = parse_css_color(&g.stops[mid_idx].color);
                let c2 = parse_css_color(&g.stops[g.stops.len() - 1].color);
                let mid_off = g.stops[mid_idx].offset.clamp(0.01, 0.99) as f32;
                BgUniforms {
                    color0: c0,
                    color1: c1,
                    color2: c2,
                    grad: [kind, angle_rad, 3.0, mid_off],
                    viewport: vp,
                }
            } else {
                let c1 = parse_css_color(&g.stops[1].color);
                BgUniforms {
                    color0: c0,
                    color1: c1,
                    color2: c1,
                    grad: [kind, angle_rad, 2.0, 0.5],
                    viewport: vp,
                }
            }
        }
    }
}

fn create_uniform_buf<T: Pod>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    data: &T,
    label: &str,
) -> wgpu::Buffer {
    let bytes = bytemuck::bytes_of(data);
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: bytes.len() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&buf, 0, bytes);
    buf
}

fn upload_rgba_tex(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    width: u32,
    height: u32,
    rgba: &[u8],
    label: &str,
) -> wgpu::Texture {
    let w = width.max(1);
    let h = height.max(1);
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: w,
            height: h,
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
            texture: &tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w * 4),
            rows_per_image: Some(h),
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    tex
}

fn clear_rt(enc: &mut wgpu::CommandEncoder, rt: &RenderTarget) {
    let _pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("clear-rt"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &rt.view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
}

fn copy_rt(enc: &mut wgpu::CommandEncoder, src: &RenderTarget, dst: &RenderTarget) {
    enc.copy_texture_to_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &src.texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyTextureInfo {
            texture: &dst.texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::Extent3d {
            width: src.width.min(dst.width),
            height: src.height.min(dst.height),
            depth_or_array_layers: 1,
        },
    );
}

fn repeater_for_node(node: &RenderNode) -> Option<RepeaterResult> {
    if !matches!(
        node.layer_type,
        LayerType::Rectangle
            | LayerType::Ellipse
            | LayerType::Star
            | LayerType::Path
            | LayerType::Text
            | LayerType::Group
    ) {
        return None;
    }
    let obj = node.extra.as_object()?;
    let num = |key: &str, fallback: f64| -> f64 {
        obj.get(key)
            .and_then(serde_json::Value::as_f64)
            .filter(|v| v.is_finite())
            .unwrap_or(fallback)
    };
    let copies = num("repeatCopies", 1.0);
    if copies <= 1.0 {
        return None;
    }
    let anchor_arr = obj
        .get("repeatAnchor")
        .and_then(serde_json::Value::as_array);
    let anchor_x = obj
        .get("repeatAnchorX")
        .and_then(serde_json::Value::as_f64)
        .filter(|v| v.is_finite())
        .or_else(|| {
            anchor_arr
                .and_then(|a| a.first())
                .and_then(serde_json::Value::as_f64)
                .filter(|v| v.is_finite())
        })
        .unwrap_or(0.0);
    let anchor_y = obj
        .get("repeatAnchorY")
        .and_then(serde_json::Value::as_f64)
        .filter(|v| v.is_finite())
        .or_else(|| {
            anchor_arr
                .and_then(|a| a.get(1))
                .and_then(serde_json::Value::as_f64)
                .filter(|v| v.is_finite())
        })
        .unwrap_or(0.0);
    let end_opacity = obj
        .get("repeatEndOpacity")
        .or_else(|| obj.get("repeatOpacity"))
        .and_then(serde_json::Value::as_f64)
        .filter(|v| v.is_finite())
        .unwrap_or(1.0);
    repeater_of(&RepeaterConfig {
        width: node.transform.width,
        height: node.transform.height,
        copies,
        x: num("repeatX", 0.0),
        y: num("repeatY", 0.0),
        rotation: num("repeatRotation", 0.0),
        scale: num("repeatScale", 1.0),
        anchor_x,
        anchor_y,
        start_opacity: num("repeatStartOpacity", 1.0),
        end_opacity,
    })
}

/// The picture of a nested scene that its own camera took, before it is laid on its layer.
struct Place {
    picture: RenderTarget,
    size: [u32; 2],
}

/// What a nested scene's own camera sees: a picture in the shape of that scene, large enough to
/// fill the frame.
fn draw_place(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    node: &RenderNode,
    lens: CameraState,
) -> Result<Place, RenderError> {
    let (scene_w, scene_h) = (
        node.transform.width.max(1.0),
        node.transform.height.max(1.0),
    );
    let (frame_w, frame_h) = (f64::from(p.out_w), f64::from(p.out_h));
    let side = f64::from(p.ctx.device.limits().max_texture_dimension_2d);
    // A shape far from the frame's gets no more than twice the frame's pixels.
    let scale = (frame_w / scene_w)
        .max(frame_h / scene_h)
        .min((2.0 * frame_w * frame_h / (scene_w * scene_h)).sqrt())
        .min(side / scene_w.max(scene_h));
    let pixels = |length: f64| (length * scale).round().max(1.0) as u32;
    let size = [pixels(scene_w), pixels(scene_h)];
    let [out_w, out_h] = size;
    let picture = RenderTarget::new(&p.ctx.device, out_w, out_h, p.pool.format, "kino-place");
    clear_rt(enc, &picture);
    let own_pool = if size == [p.out_w, p.out_h] {
        None
    } else {
        let kept = programs::store(p).place.take();
        let kept = kept.filter(|pool| {
            (pool.width, pool.height, pool.color_space) == (out_w, out_h, p.color_space)
        });
        Some(kept.unwrap_or_else(|| {
            Box::new(TargetPool::new(&p.ctx.device, out_w, out_h, p.color_space))
        }))
    };
    let mut inside = NodePassCtx {
        raster_cache: &mut *p.raster_cache,
        lut_cache: &mut *p.lut_cache,
        programs: &mut *p.programs,
        pool: own_pool.as_deref().unwrap_or(p.pool),
        out_w,
        out_h,
        scene_w: scene_w as f32,
        scene_h: scene_h as f32,
        raster_scale: (scale as f32).clamp(0.1, 4.0),
        camera: Some(lens),
        inside: Some(node.id.clone()),
        looked: None,
        world: None,
        cards: None,
        // A program in it keeps its state at this size apart.
        scene_hash: p.scene_hash.filter(|_| own_pool.is_none()),
        taken: p.taken.clone(),
        copies: p.copies.clone(),
        tree_now: p.tree_now.clone(),
        around: p.around.clone(),
        ..*p
    };
    let drawn = render_node_list(
        &mut inside,
        enc,
        &node.children,
        &picture,
        ClipRegion::default(),
    );
    if own_pool.is_some() {
        programs::store(p).place = own_pool;
    }
    drawn.map(|()| Place { picture, size })
}

/// The empty border around a leaning place, in pixels of its picture.
const PLACE_PAD: u32 = 2;

/// Lays the picture of a nested place on the box of its layer.
fn lay_place(
    p: &NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    node: &RenderNode,
    place: &Place,
    copy: Affine2D,
    dest: &RenderTarget,
    mut clip: ClipRegion,
) {
    let (width, height) = (
        node.transform.width.max(1.0),
        node.transform.height.max(1.0),
    );
    let on_canvas =
        |quad: [f64; 4]| quad_mvp(node, copy, quad, (p.scene_w, p.scene_h), p.camera.as_ref());
    let lay = |enc: &mut wgpu::CommandEncoder,
               from: &RenderTarget,
               to: &RenderTarget,
               mvp: [[f32; 4]; 4],
               clip: ClipRegion,
               [w, h]: [u32; 2]| {
        composite_quad(
            p.ctx,
            enc,
            &from.view,
            to,
            &p.pool.alt,
            mvp,
            1.0,
            "normal",
            None,
            clip,
            true,
            false,
            p.color_space,
            w,
            h,
        );
    };
    let mvp = on_canvas([0.0, 0.0, width, height]);
    let shown = shown_edges(&mvp, [p.out_w as f32, p.out_h as f32]);
    // Shown far smaller than it was drawn, it is halved first, so no detail in it flickers.
    let mut size = place.size;
    let mut smaller: Option<RenderTarget> = None;
    loop {
        let half: [u32; 2] = std::array::from_fn(|i| {
            if shown[i] <= size[i] as f32 * 0.5 && size[i] > 8 {
                size[i].div_ceil(2)
            } else {
                size[i]
            }
        });
        if half == size {
            break;
        }
        let to = RenderTarget::new(&p.ctx.device, half[0], half[1], p.pool.format, "kino-place");
        clear_rt(enc, &to);
        let from = smaller.as_ref().unwrap_or(&place.picture);
        lay(
            enc,
            from,
            &to,
            fullscreen_quad_mvp(),
            ClipRegion::default(),
            half,
        );
        (smaller, size) = (Some(to), half);
    }
    let leans = mvp[0][3].abs() + mvp[1][3].abs() > 1e-5;
    if !leans {
        let from = smaller.as_ref().unwrap_or(&place.picture);
        lay(enc, from, dest, mvp, clip, [p.out_w, p.out_h]);
        return;
    }
    // Room around it for a smooth edge.
    let wide = size.map(|s| s + 2 * PLACE_PAD);
    let framed = RenderTarget::new(&p.ctx.device, wide[0], wide[1], p.pool.format, "kino-place");
    clear_rt(enc, &framed);
    let mut inset = fullscreen_quad_mvp();
    for row in &mut inset {
        row[0] *= size[0] as f32 / wide[0] as f32;
        row[1] *= size[1] as f32 / wide[1] as f32;
    }
    let from = smaller.as_ref().unwrap_or(&place.picture);
    lay(enc, from, &framed, inset, ClipRegion::default(), wide);
    let pad = f64::from(PLACE_PAD);
    let (pad_x, pad_y) = (
        pad * width / f64::from(size[0]),
        pad * height / f64::from(size[1]),
    );
    clip.border = wide.map(|s| PLACE_PAD as f32 / s as f32);
    let quad = [-pad_x, -pad_y, width + 2.0 * pad_x, height + 2.0 * pad_y];
    lay(
        enc,
        &framed,
        dest,
        on_canvas(quad),
        clip,
        [p.out_w, p.out_h],
    );
}

/// How many pixels long the longer of a quad's two sides is on the canvas, across and down. One
/// that reaches behind the eye is as large as can be.
fn shown_edges(mvp: &[[f32; 4]; 4], [out_w, out_h]: [f32; 2]) -> [f32; 2] {
    let corner = |u: f32, v: f32| {
        let at = |i: usize| mvp[0][i] * u + mvp[1][i] * v + mvp[3][i];
        (at(3) > 1e-4).then(|| [at(0) / at(3) * out_w * 0.5, at(1) / at(3) * out_h * 0.5])
    };
    let corners = [
        corner(0.0, 0.0),
        corner(1.0, 0.0),
        corner(0.0, 1.0),
        corner(1.0, 1.0),
    ];
    let [Some(a), Some(b), Some(c), Some(d)] = corners else {
        return [f32::MAX; 2];
    };
    let long = |p: [f32; 2], q: [f32; 2]| (p[0] - q[0]).hypot(p[1] - q[1]);
    [long(a, b).max(long(c, d)), long(a, c).max(long(b, d))]
}

fn retransform_node_subtree(node: &RenderNode, parent_world: Affine2D) -> RenderNode {
    let mut cloned = node.clone();
    let world = parent_world.multiply(cloned.transform.local_matrix);
    cloned.transform.world_matrix = world;
    cloned.children = cloned
        .children
        .iter()
        .map(|c| retransform_node_subtree(c, world))
        .collect();
    cloned
}

#[derive(Debug, Clone, Copy)]
struct CachedQuadGeom {
    width: u32,
    height: u32,
    pad_x: f32,
    pad_y: f32,
    scale: f32,
}

/// Where a quad of the layer's own pixels (`[left, top, width, height]`) lands on the canvas: its
/// corners as 0..1 to clip space.
fn quad_mvp(
    node: &RenderNode,
    copy_matrix: Affine2D,
    [x, y, width, height]: [f64; 4],
    (scene_w, scene_h): (f32, f32),
    camera: Option<&CameraState>,
) -> [[f32; 4]; 4] {
    let in_3d = |m: Affine2D| {
        let [a, b, c, d, e, f] = m.0;
        Mat4::from_rows([
            [a, c, 0.0, e],
            [b, d, 0.0, f],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ])
    };
    let quad = in_3d(copy_matrix.multiply(Affine2D([width, 0.0, 0.0, height, x, y])));
    let (scene_w, scene_h) = (f64::from(scene_w.max(1.0)), f64::from(scene_h.max(1.0)));
    if let Some(cam) = camera {
        let model = node.card().model.multiply(quad);
        return mat4_to_f32_cols(camera_view_projection(cam, scene_w, scene_h).multiply(model));
    }
    let mut model = in_3d(node.transform.world_matrix).multiply(quad);
    if let Some(tilt) = node.transform.tilt_state.as_ref()
        && node.transform.has_tilt
    {
        let center = node.transform.world_matrix.transform_point(
            node.transform.width.max(1.0) * 0.5,
            node.transform.height.max(1.0) * 0.5,
        );
        model = tilt_matrix4_around_pivot(tilt, center).multiply(model);
    }
    // Zero Z row so tilted quads always stay at NDC z = 0.0 while preserving perspective W.
    let ortho = Mat4::from_rows([
        [2.0 / scene_w, 0.0, 0.0, -1.0],
        [0.0, -2.0 / scene_h, 0.0, 1.0],
        [0.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]);
    mat4_to_f32_cols(ortho.multiply(model))
}

fn build_layer_mvp_with_copy(
    node: &RenderNode,
    cached: CachedQuadGeom,
    copy_matrix: Affine2D,
    scene_w: f32,
    scene_h: f32,
    camera: Option<&CameraState>,
) -> [[f32; 4]; 4] {
    let quad = if cached.pad_x == 0.0 && cached.pad_y == 0.0 {
        let t = &node.transform;
        [0.0, 0.0, t.width.max(1.0), t.height.max(1.0)]
    } else {
        let inv_s = 1.0 / f64::from(cached.scale.max(1e-5));
        [
            -f64::from(cached.pad_x),
            -f64::from(cached.pad_y),
            f64::from(cached.width) * inv_s,
            f64::from(cached.height) * inv_s,
        ]
    };
    quad_mvp(node, copy_matrix, quad, (scene_w, scene_h), camera)
}

/// The empty border of a plain square-cornered rectangle that leans away from the eye.
fn side_border(node: &RenderNode, cached: CachedQuadGeom, mvp: &[[f32; 4]; 4]) -> [f32; 2] {
    let leans = mvp[0][3].abs() + mvp[1][3].abs() > 1e-5;
    let square = matches!(&node.kind, RenderNodeKind::Rectangle { radius, corner_radii }
        if *radius <= 0.0 && corner_radii.is_none());
    // A wider border holds a stroke or a shadow.
    if !leans || !square || cached.pad_x > PLAIN_PAD || cached.pad_y > PLAIN_PAD {
        return [0.0; 2];
    }
    [
        cached.pad_x * cached.scale / cached.width as f32,
        cached.pad_y * cached.scale / cached.height as f32,
    ]
}

fn build_node_box_mvp(
    node: &RenderNode,
    scene_w: f32,
    scene_h: f32,
    camera: Option<&CameraState>,
) -> [[f32; 4]; 4] {
    let t = &node.transform;
    let quad = [0.0, 0.0, t.width.max(1.0), t.height.max(1.0)];
    quad_mvp(node, Affine2D::IDENTITY, quad, (scene_w, scene_h), camera)
}

fn remap_effect_center_to_canvas(u: &mut crate::effects_gpu::EffectUniforms, node_uv: [f32; 4]) {
    let du = (node_uv[2] - node_uv[0]).max(1e-4);
    let dv = (node_uv[3] - node_uv[1]).max(1e-4);
    let map_x = |lx: f32| node_uv[0] + lx * du;
    let map_y = |ly: f32| node_uv[1] + ly * dv;
    match u.header[0].round() as i32 {
        // mirror (8), zoom-blur (41), spin-blur (42): center in p0.yz
        8 | 41 | 42 => {
            u.p0[1] = map_x(u.p0[1]);
            u.p0[2] = map_y(u.p0[2]);
        }
        // kaleidoscope (9): center in p0.zw
        9 => {
            u.p0[2] = map_x(u.p0[2]);
            u.p0[3] = map_y(u.p0[3]);
        }
        // focus-band (43), lens-flare (52): center in p0.xy
        43 | 52 => {
            u.p0[0] = map_x(u.p0[0]);
            u.p0[1] = map_y(u.p0[1]);
        }
        // light-rays (51): center in p1.xy
        51 => {
            u.p1[0] = map_x(u.p1[0]);
            u.p1[1] = map_y(u.p1[1]);
        }
        _ => {}
    }
}

fn fullscreen_quad_mvp() -> [[f32; 4]; 4] {
    mat4_to_f32_cols(Mat4::from_rows([
        [2.0, 0.0, 0.0, -1.0],
        [0.0, -2.0, 0.0, 1.0],
        [0.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]))
}

fn mat4_to_f32_cols(m: Mat4) -> [[f32; 4]; 4] {
    let c = m.cols;
    [
        [
            c[0][0] as f32,
            c[0][1] as f32,
            c[0][2] as f32,
            c[0][3] as f32,
        ],
        [
            c[1][0] as f32,
            c[1][1] as f32,
            c[1][2] as f32,
            c[1][3] as f32,
        ],
        [
            c[2][0] as f32,
            c[2][1] as f32,
            c[2][2] as f32,
            c[2][3] as f32,
        ],
        [
            c[3][0] as f32,
            c[3][1] as f32,
            c[3][2] as f32,
            c[3][3] as f32,
        ],
    ]
}

fn node_bounds_uv(node: &RenderNode, scene_w: f32, scene_h: f32) -> [f32; 4] {
    let inv_w = 1.0 / scene_w.max(1.0);
    let inv_h = 1.0 / scene_h.max(1.0);
    if let Some(bb) = node.world_bounds {
        return [
            (bb.x as f32 * inv_w).clamp(0.0, 1.0),
            (bb.y as f32 * inv_h).clamp(0.0, 1.0),
            (bb.right() as f32 * inv_w).clamp(0.0, 1.0),
            (bb.bottom() as f32 * inv_h).clamp(0.0, 1.0),
        ];
    }
    let m: Affine2D = node.transform.world_matrix;
    let w = node.transform.width.max(1.0);
    let h = node.transform.height.max(1.0);
    let pts: [Point; 4] = [
        m.transform_point(0.0, 0.0),
        m.transform_point(w, 0.0),
        m.transform_point(w, h),
        m.transform_point(0.0, h),
    ];
    let min_x = pts.iter().map(|pt| pt.x).fold(f64::INFINITY, f64::min) as f32;
    let min_y = pts.iter().map(|pt| pt.y).fold(f64::INFINITY, f64::min) as f32;
    let max_x = pts.iter().map(|pt| pt.x).fold(f64::NEG_INFINITY, f64::max) as f32;
    let max_y = pts.iter().map(|pt| pt.y).fold(f64::NEG_INFINITY, f64::max) as f32;
    [
        (min_x * inv_w).clamp(0.0, 1.0),
        (min_y * inv_h).clamp(0.0, 1.0),
        (max_x * inv_w).clamp(0.0, 1.0),
        (max_y * inv_h).clamp(0.0, 1.0),
    ]
}

fn compute_group_clip(
    node: &RenderNode,
    scene_w: f32,
    scene_h: f32,
    radius: f32,
    raster_scale: f32,
) -> ClipRegion {
    ClipRegion {
        rect_uv: node_bounds_uv(node, scene_w, scene_h),
        radius_px: (radius * raster_scale).max(0.0),
        active: true,
        border: [0.0; 2],
    }
}

fn parse_css_color(css: &str) -> [f32; 4] {
    if let Some(rgba) = kino_geom::paint::parse_css_color(css) {
        [
            f32::from(rgba.r) / 255.0,
            f32::from(rgba.g) / 255.0,
            f32::from(rgba.b) / 255.0,
            f32::from(rgba.a) / 255.0,
        ]
    } else {
        [0.0, 0.0, 0.0, 1.0]
    }
}

fn is_normal_blend(mode: &str) -> bool {
    blend_mode_to_id(mode) == 0
}

fn blend_mode_to_id(mode: &str) -> i32 {
    let key = mode.trim().to_ascii_lowercase();
    if key.is_empty() || key == "normal" || key == "source-over" {
        return 0;
    }
    if key == "add" || key == "plus-lighter" || key == "lighter" {
        return 1;
    }
    const MODES: [&str; 23] = [
        "multiply",
        "screen",
        "overlay",
        "darken",
        "lighten",
        "color-dodge",
        "color-burn",
        "hard-light",
        "soft-light",
        "difference",
        "exclusion",
        "hue",
        "saturation",
        "color",
        "luminosity",
        // Porter-Duff modes 17..=24 (matching shaders.wgsl:fs_layer_blend)
        "source-in",
        "source-out",
        "source-atop",
        "destination-over",
        "destination-in",
        "destination-out",
        "destination-atop",
        "xor",
    ];
    for (idx, name) in MODES.iter().enumerate() {
        if key == *name {
            return (idx as i32) + 2;
        }
    }
    0
}

struct RevealUniformData {
    mode: f32,
    progress: f32,
    angle_rad: f32,
    softness: f32,
    invert: f32,
    geom: [f32; 4],
    edge_color: [f32; 4],
}

fn reveal_uniform_params(
    reveal: Option<&kino_anim::RenderReveal>,
    out_w: u32,
    out_h: u32,
) -> RevealUniformData {
    let none = RevealUniformData {
        mode: 0.0,
        progress: 1.0,
        angle_rad: 0.0,
        softness: 0.0,
        invert: 0.0,
        geom: [0.5, 0.5, 1.0, 0.0],
        edge_color: [0.0; 4],
    };
    let Some(rev) = reveal else {
        return none;
    };
    if rev.hidden {
        return RevealUniformData {
            mode: 1.0,
            progress: 0.0,
            angle_rad: 0.0,
            softness: 0.001,
            invert: 0.0,
            geom: [0.5, 0.5, 1.0, 0.0],
            edge_color: [0.0; 4],
        };
    }
    let st = &rev.state;
    let inv_flag = st.invert.unwrap_or(false);
    let inv = if inv_flag { 1.0 } else { 0.0 };

    // Legacy non-general reveal path (preserves golden centered linear/radial parity).
    if !rev.is_general {
        let is_radial = matches!(st.shape.as_deref(), Some("radial"));
        let mode = if is_radial { 2.0 } else { 1.0 };
        let angle_deg = st.angle.unwrap_or_else(|| match st.direction.as_str() {
            "right" => 0.0,
            "down" => 90.0,
            "left" => 180.0,
            _ => -90.0,
        });
        return RevealUniformData {
            mode,
            progress: st.progress.clamp(0.0, 1.0) as f32,
            angle_rad: (angle_deg as f32).to_radians(),
            softness: (st.softness as f32).clamp(0.0, 1.0),
            invert: inv,
            geom: [0.5, 0.5, 1.0, 0.0],
            edge_color: [0.0; 4],
        };
    }

    // General wipe path: linear, radial, iris/circle, clock, diamond, barn + center + glowing edge.
    let progress = st.progress.clamp(0.0, 1.0) as f32;
    if progress >= 1.0 && !inv_flag {
        return none;
    }
    if progress >= 1.0 && inv_flag {
        return RevealUniformData {
            mode: 1.0,
            progress: 0.0,
            angle_rad: 0.0,
            softness: 0.001,
            invert: 0.0,
            geom: [0.5, 0.5, 1.0, 0.0],
            edge_color: [0.0; 4],
        };
    }

    let shape = rev
        .field
        .as_ref()
        .map(|f| f.settings.shape.as_str())
        .or(st.shape.as_deref())
        .unwrap_or("linear");
    let mode = match shape {
        "radial" => 4.0,
        "iris" | "circle" => 5.0,
        "clock" => 6.0,
        "diamond" => 7.0,
        "barn" => 8.0,
        _ => 3.0,
    };
    let angle_deg = rev
        .field
        .as_ref()
        .map(|f| f.settings.angle)
        .or(st.angle)
        .unwrap_or_else(|| {
            if shape == "clock" {
                -90.0
            } else {
                match st.direction.as_str() {
                    "right" => 0.0,
                    "down" => 90.0,
                    "left" => 180.0,
                    _ => 270.0,
                }
            }
        });
    let center_x = rev
        .field
        .as_ref()
        .map(|f| f.settings.center_x)
        .or(st.center_x)
        .unwrap_or(0.5)
        .clamp(0.0, 1.0) as f32;
    let center_y = rev
        .field
        .as_ref()
        .map(|f| f.settings.center_y)
        .or(st.center_y)
        .unwrap_or(0.5)
        .clamp(0.0, 1.0) as f32;
    let aspect = rev
        .field
        .as_ref()
        .map(|f| (f.w / f.h.max(1e-6)) as f32)
        .unwrap_or_else(|| out_w.max(1) as f32 / out_h.max(1) as f32)
        .max(1e-4);
    let band = if inv_flag {
        0.0
    } else if let Some(edges) = rev.edges {
        edges.band.clamp(0.0, 1.0) as f32
    } else if let Some(field) = &rev.field {
        (field.settings.edge_width / field.length.max(1e-6)).clamp(0.0, 1.0) as f32
    } else {
        let ew = st.edge_width.unwrap_or(0.0).max(0.0);
        let denom = if shape == "clock" {
            360.0
        } else {
            f64::from(out_w.max(out_h).max(1))
        };
        (ew / denom).clamp(0.0, 1.0) as f32
    };
    let feather = (st.softness / 100.0).clamp(0.0, 1.0) as f32;
    let edge_color = if band > 0.0 && !inv_flag {
        let css = rev
            .field
            .as_ref()
            .map(|f| f.settings.edge_color.as_str())
            .or(st.edge_color.as_deref())
            .unwrap_or("#FFFFFF");
        parse_css_color(css)
    } else {
        [0.0; 4]
    };

    RevealUniformData {
        mode,
        progress,
        angle_rad: (angle_deg as f32).to_radians(),
        softness: feather,
        invert: inv,
        geom: [center_x, center_y, aspect, band],
        edge_color,
    }
}

fn preset_value_to_evaluated(val: &serde_json::Value, time: f64) -> Option<EvaluatedEffect> {
    if let Some(name) = val.as_str() {
        if name.trim().is_empty() {
            return None;
        }
        return Some(EvaluatedEffect {
            program: None,
            operation_id: format!("preset-{name}"),
            effect: name.to_string(),
            kind: EffectKind::Ranged,
            parameters: BTreeMap::new(),
            time,
            progress: 1.0,
        });
    }
    let obj = val.as_object()?;
    let effect = obj
        .get("preset")
        .or_else(|| obj.get("effect"))
        .or_else(|| obj.get("id"))
        .and_then(|v| v.as_str())?
        .to_string();
    let progress = obj
        .get("progress")
        .and_then(|v| v.as_f64())
        .unwrap_or(1.0)
        .clamp(0.0, 1.0);
    let mut parameters = BTreeMap::new();
    for (k, v) in obj {
        if k != "preset" && k != "effect" && k != "id" && k != "progress" {
            parameters.insert(k.clone(), v.clone());
        }
    }
    Some(EvaluatedEffect {
        program: None,
        operation_id: format!("preset-{effect}"),
        effect,
        kind: EffectKind::Ranged,
        parameters,
        time,
        progress,
    })
}
