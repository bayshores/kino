//! Runs GPU programs (`kino-program`): their pipelines, helper pictures and kept states.
//!
//! This file only knows textures and passes. `compositor/programs.rs` decides what each program
//! reads (the layer, other layers, earlier frames) and when its state moves on.

use std::collections::{BTreeMap, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::num::NonZeroUsize;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use kino_program::{Program, binding};
use lru::LruCache;
use rayon::prelude::*;
use wgpu::util::DeviceExt;

mod build;
mod corners;
mod cover;
mod dots;
mod ink;
mod letters;
mod models;
mod stage;
mod watch;
mod world;

pub use watch::ProgramTime;
pub(crate) use watch::{Slot, Watch};

pub(crate) use dots::{Flock, Moving, check_count, crowd_cell};
pub(crate) use ink::{Rock, Solid};
pub(crate) use letters::LetterJob;
pub(crate) use models::{Known, ModelViews};
pub(crate) use stage::StageJob;
pub(crate) use world::{Cards, Looking, MAX_CARDS, World, WorldCard};

use crate::RenderError;
use crate::compositor::TargetPool;
use crate::flow_gpu::FlowStore;
use crate::fluid_gpu::Fluid;
use crate::gpu_context::{GpuContext, RenderTarget};
use crate::ground_gpu::GroundPasses;

/// Compiled programs kept per compositor.
const KEPT_PROGRAMS: usize = 64;
/// Surfaces of different fineness, at most 6 MB each.
const KEPT_GRIDS: usize = 8;
/// Lists of numbers kept on the GPU, at most half a megabyte a program.
const KEPT_LISTS: usize = 32;
/// Bytes of simulation states kept per compositor, oldest out first.
const KEPT_STATE_BYTES: u64 = 384 * 1024 * 1024;
/// A state up to this many bytes is kept ten times a second, larger ones once: a check that jumps
/// around in time then replays a few ticks, not half a second.
const SMALL_STATE_BYTES: u64 = 256 * 1024;
/// Bytes of earlier and later frames kept per compositor, and the most one program's take: longer
/// ones hold smaller frames.
const KEPT_PASTS_BYTES: u64 = 1024 * 1024 * 1024;
const KEPT_PAST_BYTES: u64 = 256 * 1024 * 1024;
/// The last ticks kept of a state that another program reads a little behind.
const RECENT_TICKS: i64 = 4;
/// Samples per pixel for dots and bent surfaces.
const SAMPLES: u32 = 4;
/// Smaller copies made of a layer a bent surface shows.
const MIPS: u32 = 6;
/// The distance field's longest side, in cells.
const EDGE_GRID: u32 = 1_024;
const STATE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// Cells a side of the grid that tells where a picture's ink is.
const INK_GRID: u32 = 1_024;
/// Bindings that hold several pictures: the earlier frames, each picture's motion and the like.
const ARRAYS: [u32; 5] = [8, 14, 16, binding::RIMS, binding::AROUND];
/// How many cells a distance field has for a picture of this size.
fn edge_grid([w, h]: [u32; 2]) -> [u32; 2] {
    let shrink = (EDGE_GRID as f32 / w.max(h).max(1) as f32).min(1.0);
    [w, h].map(|side| ((side as f32 * shrink).round() as u32).max(1))
}

/// The binding numbers of a program's pictures, in the order `bind` lists them.
fn pictures() -> impl Iterator<Item = u32> {
    (2..binding::ROWS)
        .chain((4..kino_program::MAX_INPUTS).map(binding::input))
        .chain([binding::RIMS, binding::AROUND])
}

/// A place through a perspective, as WGSL lays a `mat3x3f` out: three columns of four.
pub(crate) type Warp = [[f32; 4]; 3];

/// Mirrors `KinoFrame` in kino-program's prelude.
#[repr(C)]
#[derive(Debug, Copy, Clone, Pod, Zeroable)]
pub(crate) struct ProgramFrame {
    pub res: [f32; 4],
    pub size: [f32; 4],
    pub axes: [f32; 4],
    pub reach: [f32; 4],
    pub to_canvas: Warp,
    pub to_local: Warp,
    pub clock: [f32; 4],
    pub misc: [f32; 4],
    pub shape: [f32; 4],
    pub field: [f32; 4],
    pub sound: [f32; 4],
    pub pulse: [f32; 4],
    pub bands: [[f32; 4]; 2],
    pub past: [f32; 4],
    pub in_canvas: [Warp; kino_program::MAX_INPUTS],
    pub in_local: [Warp; kino_program::MAX_INPUTS],
    pub params: [[f32; 4]; kino_program::MAX_PARAMS],
    pub times: [[f32; 4]; kino_program::TIME_SOURCES],
}

/// The pictures one pass reads; anything left out is an empty picture.
#[derive(Default, Clone)]
pub(crate) struct ProgramViews {
    pub layer: Option<wgpu::TextureView>,
    pub behind: Option<wgpu::TextureView>,
    pub was: Option<wgpu::TextureView>,
    pub was2: Option<wgpu::TextureView>,
    pub edge: Option<wgpu::TextureView>,
    pub depth: Option<wgpu::TextureView>,
    pub past: Option<wgpu::TextureView>,
    pub inputs: [Option<wgpu::TextureView>; kino_program::MAX_INPUTS],
    pub now: Option<wgpu::TextureView>,
    pub flow: Option<wgpu::TextureView>,
    /// The outgoing shot of a transition.
    pub from: Option<wgpu::TextureView>,
    /// How much ink each part of the pictures holds.
    pub inks: Option<wgpu::TextureView>,
    /// How far each spot is from the outline of each input.
    pub rims: Option<wgpu::TextureView>,
    /// The pictures that go on past the canvas, with what lies there.
    pub around: Option<wgpu::TextureView>,
    /// The lists of numbers it reads.
    pub lists: Option<wgpu::Buffer>,
    /// The 3D objects it reads.
    pub models: Option<ModelViews>,
}

/// One checked program and its pipelines for one target format.
pub(crate) struct ReadyProgram {
    pub program: Program,
    pub paint: Option<wgpu::RenderPipeline>,
    pub step: Option<wgpu::RenderPipeline>,
    pub step2: Option<wgpu::RenderPipeline>,
    pub force: Option<wgpu::RenderPipeline>,
    /// Dots or a bent surface: solid parts first, then see-through ones.
    pub solid: Option<wgpu::RenderPipeline>,
    pub clear: Option<wgpu::RenderPipeline>,
    /// Where each letter of a text program ends up.
    place: Option<wgpu::RenderPipeline>,
    /// Moves dots that remember.
    pub fly: Option<wgpu::ComputePipeline>,
    /// Draws them lit, focused or with an open shutter, in place of `solid` and `clear`.
    pub stage: Option<stage::StagePipes>,
    /// Sends rays into a drawn place.
    pub world: Option<world::WorldPipes>,
}

/// A state at one earlier tick: its pictures and its dots.
type Kept = (RenderTarget, Option<RenderTarget>, Option<Flock>);

/// One simulation: its state after `tick`, and copies of it at earlier ticks.
pub(crate) struct Sim {
    pub now: RenderTarget,
    pub spare: RenderTarget,
    pub now2: Option<RenderTarget>,
    pub spare2: Option<RenderTarget>,
    /// The dots `fly` moves.
    pub flock: Option<Flock>,
    /// The last tick that ran; -1 before the first.
    pub tick: i64,
    kept: BTreeMap<i64, Kept>,
    /// It was asked for an earlier tick, so another program reads it a little behind: the last
    /// ticks are kept too.
    looks_back: bool,
    used: u64,
}

struct Helpers {
    /// For pictures that blend between pixels, and for ones that do not.
    bgls: [wgpu::BindGroupLayout; 2],
    layouts: [wgpu::PipelineLayout; 2],
    shader: wgpu::ShaderModule,
    pipes: HashMap<(&'static str, wgpu::TextureFormat), wgpu::RenderPipeline>,
}

pub(crate) struct ProgramStore {
    bgl: wgpu::BindGroupLayout,
    layout: wgpu::PipelineLayout,
    sampler: wgpu::Sampler,
    blank: wgpu::TextureView,
    blank_array: wgpu::TextureView,
    corners: LruCache<u32, wgpu::Buffer>,
    no_lists: wgpu::Buffer,
    /// By what is in them.
    lists: LruCache<u64, wgpu::Buffer>,
    ready: LruCache<(String, wgpu::TextureFormat), Arc<ReadyProgram>>,
    helpers: Helpers,
    letters: letters::LetterStore,
    models: models::ModelStore,
    dots: dots::DotStore,
    sims: HashMap<u64, Sim>,
    clock: u64,
    pasts: Vec<(u64, Past)>,
    fluid: Option<Fluid>,
    pub watch: Watch,
    /// The working pictures of the last input drawn finer than the canvas (`//! input words x3`).
    pub close: Option<Box<TargetPool>>,
    /// The same for the pictures that go on past the canvas.
    pub around: Option<Box<TargetPool>>,
    /// The targets a nested scene of another shape than the frame is drawn in.
    pub place: Option<Box<TargetPool>>,
    /// Made when a program first reads motion.
    flows: Option<FlowStore>,
    /// Made when a program first asks for light, focus or shutter.
    stage: Option<stage::StageStore>,
    stage_bgl: wgpu::BindGroupLayout,
    world: world::WorldStore,
    /// Made when something first stands on a layer or a lens blurs one that runs away from it.
    pub ground: Option<GroundPasses>,
}

/// The frames `before()` and `after()` read: rings of pictures, each on a fixed beat of the clock,
/// so the next output frame reuses all but the newest.
pub(crate) struct Past {
    pub texture: wgpu::Texture,
    pub size: [u32; 3],
    /// The clock beat each slot holds.
    pub ticks: Vec<i64>,
}

/// Programs draw with their pictures, and move their dots by them.
const STAGES: wgpu::ShaderStages =
    wgpu::ShaderStages::VERTEX_FRAGMENT.union(wgpu::ShaderStages::COMPUTE);

fn texture_entry(
    binding: u32,
    dimension: wgpu::TextureViewDimension,
    filterable: bool,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: STAGES,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable },
            view_dimension: dimension,
            multisampled: false,
        },
        count: None,
    }
}

fn frame_entries() -> [wgpu::BindGroupLayoutEntry; 2] {
    [
        wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: STAGES,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 1,
            visibility: STAGES,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        },
    ]
}

fn make_texture(
    device: &wgpu::Device,
    label: &str,
    [width, height, layers]: [u32; 3],
    mips: u32,
    samples: u32,
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    let extra = if samples > 1 {
        wgpu::TextureUsages::empty()
    } else {
        wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC
    };
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: layers.max(1),
        },
        mip_level_count: mips,
        sample_count: samples,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | extra,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

fn array_view(texture: &wgpu::Texture) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    })
}

/// Pictures of one size as the layers of one texture.
pub(crate) fn stacked(
    device: &wgpu::Device,
    enc: &mut wgpu::CommandEncoder,
    pictures: &[RenderTarget],
) -> wgpu::TextureView {
    let first = &pictures[0];
    if pictures.len() == 1 {
        return array_view(&first.texture);
    }
    let (size, format) = ([first.width, first.height], first.texture.format());
    let all = [size[0], size[1], pictures.len() as u32];
    let stack = make_texture(device, "program-around", all, 1, 1, format);
    for (z, picture) in pictures.iter().enumerate() {
        let mut into = stack.as_image_copy();
        into.origin.z = z as u32;
        enc.copy_texture_to_texture(
            picture.texture.as_image_copy(),
            into,
            wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
        );
    }
    array_view(&stack)
}

fn color_pass<'a>(
    enc: &'a mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    slot: Option<&Slot>,
) -> wgpu::RenderPass<'a> {
    enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("program-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: slot.map(Slot::writes),
        occlusion_query_set: None,
        multiview_mask: None,
    })
    .forget_lifetime()
}

fn list_buffer(device: &wgpu::Device, rows: &[[f32; 4]]) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("program-lists"),
        contents: bytemuck::cast_slice(rows),
        usage: wgpu::BufferUsages::STORAGE,
    })
}

impl ProgramStore {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let two = wgpu::TextureViewDimension::D2;
        let mut entries = frame_entries().to_vec();
        entries.extend(pictures().map(|binding| {
            let dimension = if ARRAYS.contains(&binding) {
                wgpu::TextureViewDimension::D2Array
            } else {
                two
            };
            texture_entry(binding, dimension, true)
        }));
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: binding::ROWS,
            visibility: STAGES,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        });
        entries.extend(models::entries());
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("program-bgl"),
            entries: &entries,
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("program-layout"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("program-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        // New textures start out transparent black, which is what an unused picture reads as.
        let empty = make_texture(
            device,
            "program-blank",
            [1, 1, 1],
            1,
            1,
            wgpu::TextureFormat::Rgba8Unorm,
        );
        // Distance cells are 32-bit floats, which this GPU reads one by one but does not blend.
        let bgls = [true, false].map(|filterable| {
            let mut list = frame_entries().to_vec();
            list.push(texture_entry(2, two, filterable));
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("program-helper-bgl"),
                entries: &list,
            })
        });
        let helpers = Helpers {
            layouts: [0, 1].map(|i| {
                device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("program-helper-layout"),
                    bind_group_layouts: &[Some(&bgls[i])],
                    immediate_size: 0,
                })
            }),
            bgls,
            shader: device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("program-helpers"),
                source: wgpu::ShaderSource::Wgsl(include_str!("program_passes.wgsl").into()),
            }),
            pipes: HashMap::new(),
        };
        let letters = letters::LetterStore::new(device, &bgl);
        let world = world::WorldStore::new(device, &bgl);
        Self {
            blank: empty.create_view(&wgpu::TextureViewDescriptor::default()),
            blank_array: array_view(&empty),
            layout,
            sampler,
            no_lists: list_buffer(device, &[[0.0; 4]; kino_program::MAX_DATA]),
            lists: LruCache::new(NonZeroUsize::new(KEPT_LISTS).unwrap_or(NonZeroUsize::MIN)),
            corners: LruCache::new(NonZeroUsize::new(KEPT_GRIDS).unwrap_or(NonZeroUsize::MIN)),
            ready: LruCache::new(NonZeroUsize::new(KEPT_PROGRAMS).unwrap_or(NonZeroUsize::MIN)),
            dots: dots::DotStore::new(device, &bgl, &letters.bgl),
            letters,
            bgl,
            helpers,
            models: models::ModelStore::new(device),
            sims: HashMap::new(),
            clock: 0,
            pasts: Vec::new(),
            fluid: None,
            watch: Watch::new(device),
            close: None,
            around: None,
            place: None,
            flows: None,
            stage: None,
            ground: None,
            stage_bgl: stage::bind_layout(device),
            world,
        }
    }

    pub(crate) fn flows(&mut self, device: &wgpu::Device) -> &mut FlowStore {
        self.flows.get_or_insert_with(|| FlowStore::new(device))
    }

    /// The pipelines of `code` for `format`, built on first use.
    pub(crate) fn ready(
        &mut self,
        device: &wgpu::Device,
        code: &str,
        format: wgpu::TextureFormat,
    ) -> Result<Arc<ReadyProgram>, RenderError> {
        let key = (code.to_string(), format);
        if let Some(found) = self.ready.get(&key) {
            return Ok(found.clone());
        }
        let ready = Arc::new(build::build(device, self.layouts(), code, format)?);
        self.ready.put(key, ready.clone());
        Ok(ready)
    }

    fn layouts(&self) -> build::Layouts<'_> {
        build::Layouts {
            groups: [
                &self.bgl,
                &self.letters.bgl,
                &self.dots.draw_bgl,
                &self.stage_bgl,
            ],
            full: &self.layout,
            letters: &self.letters.layout,
            dots: &self.dots.draw,
            fly: &self.dots.fly,
            world: &self.world.layout,
        }
    }

    /// Builds the programs of `codes` that are not built yet, side by side: one alone takes 50 to
    /// 200 ms. A mistake in one is told when it is drawn.
    pub(crate) fn build_all<'c>(
        &mut self,
        device: &wgpu::Device,
        codes: impl Iterator<Item = &'c str>,
        format: wgpu::TextureFormat,
    ) {
        let mut missing: Vec<(String, wgpu::TextureFormat)> = Vec::new();
        for code in codes.take(KEPT_PROGRAMS) {
            let key = (code.to_string(), format);
            if !self.ready.contains(&key) && !missing.contains(&key) {
                missing.push(key);
            }
        }
        if missing.len() < 2 {
            return;
        }
        let layouts = self.layouts();
        let built: Vec<_> = missing
            .into_par_iter()
            .filter_map(|key| {
                let ready = build::build(device, layouts, &key.0, format).ok()?;
                Some((key, Arc::new(ready)))
            })
            .collect();
        for (key, ready) in built {
            self.ready.put(key, ready);
        }
    }

    /// The corners to draw for a surface of `grid` squares a side, or for dots with 0.
    pub(crate) fn corners(&mut self, device: &wgpu::Device, grid: u32) -> wgpu::Buffer {
        let made = || corners::buffer(device, grid);
        self.corners.get_or_insert(grid, made).clone()
    }

    /// `rows` on the GPU, the same buffer for the same numbers.
    pub(crate) fn lists(&mut self, device: &wgpu::Device, rows: &[[f32; 4]]) -> wgpu::Buffer {
        let mut hash = DefaultHasher::new();
        bytemuck::cast_slice::<_, u8>(rows).hash(&mut hash);
        let made = || list_buffer(device, rows);
        self.lists.get_or_insert(hash.finish(), made).clone()
    }

    /// `models` on the GPU, the same volumes for the same files.
    pub(crate) fn models(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        models: &[Known],
    ) -> ModelViews {
        self.models.views(device, queue, models)
    }

    pub(crate) fn bind(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: &ProgramFrame,
        views: &ProgramViews,
    ) -> wgpu::BindGroup {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("program-frame"),
            size: std::mem::size_of::<ProgramFrame>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&buffer, 0, bytemuck::bytes_of(frame));
        let flat = [
            &views.layer,
            &views.behind,
            &views.was,
            &views.was2,
            &views.edge,
            &views.depth,
            &views.past,
            &views.inputs[0],
            &views.inputs[1],
            &views.inputs[2],
            &views.inputs[3],
            &views.now,
            &views.flow,
            &views.from,
            &views.inks,
            &views.inputs[4],
            &views.inputs[5],
            &views.inputs[6],
            &views.inputs[7],
            &views.rims,
            &views.around,
        ];
        let mut entries = vec![
            wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&self.sampler),
            },
        ];
        entries.extend(flat.iter().zip(pictures()).map(|(view, binding)| {
            let blank = if ARRAYS.contains(&binding) {
                &self.blank_array
            } else {
                &self.blank
            };
            wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::TextureView(view.as_ref().unwrap_or(blank)),
            }
        }));
        entries.push(wgpu::BindGroupEntry {
            binding: binding::ROWS,
            resource: (views.lists.as_ref())
                .unwrap_or(&self.no_lists)
                .as_entire_binding(),
        });
        let models = views.models.as_ref().unwrap_or(&self.models.blank);
        for (binding, view) in [
            (binding::MODEL_FAR, &models.far),
            (binding::MODEL_COLOR, &models.tint),
        ] {
            entries.push(wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::TextureView(view),
            });
        }
        entries.push(wgpu::BindGroupEntry {
            binding: binding::MODEL_ROWS,
            resource: models.rows.as_entire_binding(),
        });
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("program-bg"),
            layout: &self.bgl,
            entries: &entries,
        })
    }

    /// Runs a helper pass from `program_passes.wgsl` into `target`.
    #[allow(clippy::too_many_arguments)]
    fn helper(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        (entry, grid): (&'static str, [f32; 4]),
        source: &wgpu::TextureView,
        target: (&wgpu::TextureView, wgpu::TextureFormat),
    ) {
        let helpers = &mut self.helpers;
        let kind = usize::from(matches!(entry, "fs_edge_jump" | "fs_edge_done"));
        let pipe = helpers.pipes.entry((entry, target.1)).or_insert_with(|| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&helpers.layouts[kind]),
                vertex: wgpu::VertexState {
                    module: &helpers.shader,
                    entry_point: Some("vs_pass"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &helpers.shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(target.1.into())],
                }),
                multiview_mask: None,
                cache: None,
            })
        });
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("program-helper-frame"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&buffer, 0, bytemuck::bytes_of(&grid));
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("program-helper-bg"),
            layout: &helpers.bgls[kind],
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(source),
                },
            ],
        });
        let mut pass = color_pass(enc, target.0, None);
        pass.set_pipeline(pipe);
        pass.set_bind_group(0, &bind, &[]);
        pass.draw(0..3, 0..1);
    }

    /// The layer's signed distance field, in scene units, negative inside.
    pub(crate) fn edge_field(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        layer: &RenderTarget,
        units_per_pixel: f32,
    ) -> wgpu::TextureView {
        let [w, h] = edge_grid([layer.width, layer.height]);
        let done = make_texture(device, "program-edge", [w, h, 1], 1, 1, STATE_FORMAT)
            .create_view(&wgpu::TextureViewDescriptor::default());
        let unit = units_per_pixel * layer.width as f32 / w as f32;
        self.draw_edges(device, queue, enc, (&layer.view, &done), ([w, h], unit));
        done
    }

    /// The same for each input in `wanted` (bit 1 the first), a page each. `scene` is how wide it is.
    pub(crate) fn rims(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        (views, wanted): (&ProgramViews, u32),
        (canvas, scene): ([u32; 2], f32),
    ) -> Option<wgpu::TextureView> {
        if wanted == 0 {
            return None;
        }
        let [w, h] = edge_grid(canvas);
        // The first bit is the layer's own.
        let pages = 31 - wanted.leading_zeros();
        let all = make_texture(device, "program-rims", [w, h, pages], 1, 1, STATE_FORMAT);
        for (i, picture) in views.inputs.iter().enumerate() {
            let Some(picture) = picture.as_ref().filter(|_| wanted & (2 << i) != 0) else {
                continue;
            };
            let page = all.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_array_layer: i as u32,
                array_layer_count: Some(1),
                ..Default::default()
            });
            let grid = ([w, h], scene / w as f32);
            self.draw_edges(device, queue, enc, (picture, &page), grid);
        }
        Some(all.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        }))
    }

    /// Draws the distance field of `picture` into `done`, a grid of cells `unit` scene units wide.
    fn draw_edges(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        (picture, done): (&wgpu::TextureView, &wgpu::TextureView),
        ([w, h], unit): ([u32; 2], f32),
    ) {
        let cells = wgpu::TextureFormat::Rgba32Float;
        let make = |label| {
            make_texture(device, label, [w, h, 1], 1, 1, cells)
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        let (mut from, mut to) = (make("program-edge-a"), make("program-edge-b"));
        let grid = |jump: u32| [w as f32, h as f32, jump as f32, unit];
        self.helper(
            device,
            queue,
            enc,
            ("fs_edge_start", grid(0)),
            picture,
            (&from, cells),
        );
        let mut jump = w.max(h).next_power_of_two() / 2;
        while jump >= 1 {
            self.helper(
                device,
                queue,
                enc,
                ("fs_edge_jump", grid(jump)),
                &from,
                (&to, cells),
            );
            std::mem::swap(&mut from, &mut to);
            jump /= 2;
        }
        self.helper(
            device,
            queue,
            enc,
            ("fs_edge_done", grid(0)),
            &from,
            (done, STATE_FORMAT),
        );
    }

    /// How much ink each part of the pictures in `wanted` (a bit each) holds, halved down to one
    /// cell, for `spot`.
    pub(crate) fn ink_map(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        views: &ProgramViews,
        wanted: u32,
    ) -> Option<wgpu::TextureView> {
        let pictures = std::iter::once(&views.layer)
            .chain(&views.inputs)
            .chain([&views.from]);
        let layers = 32 - wanted.leading_zeros();
        if layers == 0 {
            return None;
        }
        let levels = INK_GRID.ilog2() + 1;
        let format = wgpu::TextureFormat::R16Float;
        let size = [INK_GRID, INK_GRID, layers];
        let map = make_texture(device, "program-ink", size, levels, 1, format);
        for (n, picture) in pictures.enumerate() {
            let Some(picture) = picture.as_ref().filter(|_| wanted & (1 << n) != 0) else {
                continue;
            };
            let level = |i: u32| {
                map.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    base_mip_level: i,
                    mip_level_count: Some(1),
                    base_array_layer: n as u32,
                    array_layer_count: Some(1),
                    ..Default::default()
                })
            };
            let grid = |i: u32| [(INK_GRID >> i) as f32, (INK_GRID >> i) as f32, 0.0, 0.0];
            let mut to = level(0);
            self.helper(
                device,
                queue,
                enc,
                ("fs_ink", grid(0)),
                picture,
                (&to, format),
            );
            for i in 1..levels {
                let from = std::mem::replace(&mut to, level(i));
                self.helper(
                    device,
                    queue,
                    enc,
                    ("fs_half", grid(i)),
                    &from,
                    (&to, format),
                );
            }
        }
        Some(map.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        }))
    }

    /// The layer with smaller copies of itself, so a surface that shrinks stays clean.
    pub(crate) fn with_mips(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        layer: &RenderTarget,
        format: wgpu::TextureFormat,
    ) -> wgpu::TextureView {
        let texture = mipped(device, [layer.width, layer.height], MIPS, format);
        enc.copy_texture_to_texture(
            layer.texture.as_image_copy(),
            texture.as_image_copy(),
            layer.texture.size(),
        );
        self.fill_mips(device, queue, enc, &texture)
    }

    /// A picture for each layer that stands in a drawn place.
    pub(crate) fn card_pictures(
        &self,
        device: &wgpu::Device,
        size: [u32; 3],
        format: wgpu::TextureFormat,
    ) -> wgpu::Texture {
        make_texture(device, "world-cards", size, 1, 1, format)
    }

    /// Puts a smaller copy of `picture` on one page of `cards`.
    pub(crate) fn keep_card(
        &mut self,
        ctx: &GpuContext,
        enc: &mut wgpu::CommandEncoder,
        picture: &RenderTarget,
        (cards, page): (&wgpu::Texture, u32),
        [width, height, _]: [u32; 3],
    ) {
        let to = cards.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2),
            base_array_layer: page,
            array_layer_count: Some(1),
            ..Default::default()
        });
        let grid = [width as f32, height as f32, 0.0, 0.0];
        let into = (&to, cards.format());
        self.helper(
            &ctx.device,
            &ctx.queue,
            enc,
            ("fs_half", grid),
            &picture.view,
            into,
        );
    }

    /// Draws each smaller copy of a picture from the one above it.
    fn fill_mips(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
    ) -> wgpu::TextureView {
        let format = texture.format();
        let level = |i: u32| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                base_mip_level: i,
                mip_level_count: Some(1),
                ..Default::default()
            })
        };
        for i in 1..texture.mip_level_count() {
            let grid = [
                (texture.width() >> i).max(1) as f32,
                (texture.height() >> i).max(1) as f32,
                0.0,
                0.0,
            ];
            let (from, to) = (level(i - 1), level(i));
            self.helper(device, queue, enc, ("fs_half", grid), &from, (&to, format));
        }
        texture.create_view(&wgpu::TextureViewDescriptor::default())
    }

    /// Takes out the earlier frames kept under `key`, or an empty ring of them.
    pub(crate) fn take_past(
        &mut self,
        device: &wgpu::Device,
        key: u64,
        [width, height, count]: [u32; 3],
        format: wgpu::TextureFormat,
    ) -> Past {
        if let Some(i) = self.pasts.iter().position(|(k, _)| *k == key) {
            return self.pasts.remove(i).1;
        }
        let pixel = u64::from(format.block_copy_size(None).unwrap_or(8));
        let full = u64::from(width) * u64::from(height) * u64::from(count) * pixel;
        let shrink = (KEPT_PAST_BYTES as f64 / full as f64).min(1.0).sqrt();
        let side = |v: u32| ((f64::from(v) * shrink).floor() as u32).max(1);
        let size = [side(width), side(height), count];
        Past {
            texture: make_texture(device, "program-past", size, 1, 1, format),
            size,
            ticks: vec![i64::MIN; count as usize],
        }
    }

    /// Copies one frame into a slot of the ring.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn keep_past(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        past: &mut Past,
        slot: usize,
        tick: i64,
        frame: Option<&RenderTarget>,
        format: wgpu::TextureFormat,
    ) {
        let view = past.texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2),
            base_array_layer: slot as u32,
            array_layer_count: Some(1),
            ..Default::default()
        });
        let source = frame.map_or_else(|| self.blank.clone(), |f| f.view.clone());
        let grid = [past.size[0] as f32, past.size[1] as f32, 0.0, 0.0];
        self.helper(
            device,
            queue,
            enc,
            ("fs_half", grid),
            &source,
            (&view, format),
        );
        past.ticks[slot] = tick;
    }

    pub(crate) fn put_past(&mut self, key: u64, past: Past) -> wgpu::TextureView {
        let view = past.texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        self.pasts.push((key, past));
        let bytes = |past: &Past| {
            let pixel = past.texture.format().block_copy_size(None).unwrap_or(8);
            past.size.iter().map(|v| u64::from(*v)).product::<u64>() * u64::from(pixel)
        };
        let mut total: u64 = self.pasts.iter().map(|(_, p)| bytes(p)).sum();
        while total > KEPT_PASTS_BYTES && self.pasts.len() > 1 {
            total -= bytes(&self.pasts.remove(0).1);
        }
        view
    }

    /// Takes a simulation out to move it on, making it when it is new. Its state is at or before
    /// `tick` afterwards: a jump goes to the nearest kept copy before it.
    pub(crate) fn take_sim(
        &mut self,
        device: &wgpu::Device,
        enc: &mut wgpu::CommandEncoder,
        key: u64,
        (width, height): (u32, u32),
        (two, flies): (bool, bool),
        tick: i64,
    ) -> Sim {
        let make = |label| RenderTarget::new(device, width, height, STATE_FORMAT, label);
        let mut sim = self.sims.remove(&key).unwrap_or_else(|| Sim {
            now: make("program-state-a"),
            spare: make("program-state-b"),
            now2: two.then(|| make("program-state2-a")),
            spare2: two.then(|| make("program-state2-b")),
            flock: flies.then(|| Flock::new(device, 1)),
            tick: -1,
            kept: BTreeMap::new(),
            looks_back: false,
            used: 0,
        });
        let back = sim.kept.range(..=tick).next_back();
        let ahead = back.is_some_and(|(at, _)| *at > sim.tick);
        if sim.tick > tick || ahead {
            sim.looks_back |= !ahead;
            if let Some(flock) = &sim.flock {
                flock.return_to(enc, back.and_then(|(_, (_, _, dots))| dots.as_ref()));
            }
            if let Some((at, (first, second, _))) = back {
                copy(enc, first, &sim.now);
                if let (Some(from), Some(to)) = (second, &sim.now2) {
                    copy(enc, from, to);
                }
                sim.tick = *at;
            } else {
                // A fresh texture reads as zero, the state before the first tick.
                sim.now = make("program-state-a");
                sim.now2 = two.then(|| make("program-state2-a"));
                sim.tick = -1;
            }
        }
        sim
    }

    /// Keeps a copy of the state for later jumps back: every `second` ticks (ten times as often when
    /// it is small), and the last few of a state that is read a little behind.
    pub(crate) fn keep_copy(
        &self,
        device: &wgpu::Device,
        enc: &mut wgpu::CommandEncoder,
        sim: &mut Sim,
        second: i64,
    ) {
        let pixels = u64::from(sim.now.width) * u64::from(sim.now.height) * 16;
        let dots = sim.flock.as_ref().map_or(0, |dots| dots.now.size());
        let every = if pixels + dots <= SMALL_STATE_BYTES {
            (second / 10).max(1)
        } else {
            second
        };
        let whole = sim.tick % every == 0;
        if !(whole || sim.looks_back) || sim.kept.contains_key(&sim.tick) {
            return;
        }
        let old = sim.tick - RECENT_TICKS;
        sim.kept.retain(|tick, _| *tick % every == 0 || *tick > old);
        let duplicate = |enc: &mut wgpu::CommandEncoder, from: &RenderTarget| {
            let to = RenderTarget::new(
                device,
                from.width,
                from.height,
                STATE_FORMAT,
                "program-state-kept",
            );
            copy(enc, from, &to);
            to
        };
        let first = duplicate(enc, &sim.now);
        let second = sim.now2.as_ref().map(|t| duplicate(enc, t));
        let dots = sim.flock.as_ref().map(|dots| dots.copy(device, enc));
        sim.kept.insert(sim.tick, (first, second, dots));
    }

    /// Moves the dots of `sim` on by one step.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn fly(
        &mut self,
        device: &wgpu::Device,
        enc: &mut wgpu::CommandEncoder,
        ready: &ReadyProgram,
        groups: (&wgpu::BindGroup, Option<&wgpu::BindGroup>),
        sim: &mut Sim,
        moving: &Moving,
        slot: Option<&Slot>,
    ) {
        if let Some(fly) = &ready.fly {
            let crowds = ready.program.crowds;
            dots::step(
                &mut self.dots,
                device,
                enc,
                fly,
                groups,
                sim,
                crowds,
                moving,
                slot,
            );
        }
    }

    /// Every dot of the only simulation, as its 32 numbers.
    #[cfg(test)]
    pub(crate) fn dots_now(&self, ctx: &crate::gpu_context::GpuContext) -> Vec<[f32; 32]> {
        assert_eq!(self.sims.len(), 1, "one simulation at a time");
        let flock = self.sims.values().find_map(|sim| sim.flock.as_ref());
        dots::read(ctx, &flock.expect("a flock").now)
    }

    /// What the draw passes read of remembered dots.
    pub(crate) fn shown_dots(&self, device: &wgpu::Device, dots: &wgpu::Buffer) -> wgpu::BindGroup {
        self.dots.shown(device, dots)
    }

    /// The liquid solver, built on first use.
    pub(crate) fn fluid(&mut self, device: &wgpu::Device) -> &mut Fluid {
        self.fluid
            .get_or_insert_with(|| Fluid::new(device, STATE_FORMAT))
    }

    /// Puts a simulation back and drops the ones used longest ago past the byte limit.
    pub(crate) fn put_sim(&mut self, key: u64, mut sim: Sim) {
        self.clock += 1;
        sim.used = self.clock;
        self.sims.insert(key, sim);
        let bytes = |sim: &Sim| {
            let one = u64::from(sim.now.width) * u64::from(sim.now.height) * 8;
            let sets = 2 + sim.kept.len() as u64;
            let kept = sim.kept.values().filter_map(|(_, _, dots)| dots.as_ref());
            let own = sim.flock.as_ref().map_or(0, |dots| dots.now.size() * 2);
            let dots = own + kept.map(|dots| dots.now.size()).sum::<u64>();
            one * sets * if sim.now2.is_some() { 2 } else { 1 } + dots
        };
        let mut total: u64 = self.sims.values().map(bytes).sum();
        while total > KEPT_STATE_BYTES {
            let oldest = self
                .sims
                .iter()
                .filter(|(k, _)| **k != key)
                .min_by_key(|(_, s)| s.used)
                .map(|(k, _)| *k);
            if let Some(old) = oldest {
                if let Some(gone) = self.sims.remove(&old) {
                    total -= bytes(&gone);
                }
                continue;
            }
            // Only this simulation is left: thin out its own copies, keeping every second one.
            let Some(own) = self.sims.get_mut(&key) else {
                break;
            };
            if own.kept.len() < 2 {
                break;
            }
            let mut keep = false;
            own.kept.retain(|_, _| {
                keep = !keep;
                keep
            });
            total = self.sims.values().map(bytes).sum();
        }
    }
}

/// A picture with room for smaller copies of itself, at most `most` sizes.
fn mipped(
    device: &wgpu::Device,
    [width, height]: [u32; 2],
    most: u32,
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    let levels = (32 - width.min(height).leading_zeros()).clamp(1, most);
    let size = [width, height, 1];
    make_texture(device, "program-mips", size, levels, 1, format)
}

fn copy(enc: &mut wgpu::CommandEncoder, from: &RenderTarget, to: &RenderTarget) {
    enc.copy_texture_to_texture(
        from.texture.as_image_copy(),
        to.texture.as_image_copy(),
        from.texture.size(),
    );
}

/// Draws a full-frame pass (`paint`, `step`) into `target`.
pub(crate) fn draw_full(
    enc: &mut wgpu::CommandEncoder,
    pipe: &wgpu::RenderPipeline,
    bind: &wgpu::BindGroup,
    target: &wgpu::TextureView,
    slot: Option<&Slot>,
) {
    let mut pass = color_pass(enc, target, slot);
    pass.set_pipeline(pipe);
    pass.set_bind_group(0, bind, &[]);
    pass.draw(0..3, 0..1);
}

/// Draws dots or a bent surface into `target`, with depth and smooth edges. Text programs also
/// bring their letters, and ones that remember their dots.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_solid(
    device: &wgpu::Device,
    enc: &mut wgpu::CommandEncoder,
    ready: &ReadyProgram,
    bind: &wgpu::BindGroup,
    (letters, dots): (Option<&wgpu::BindGroup>, Option<&wgpu::BindGroup>),
    target: &RenderTarget,
    format: wgpu::TextureFormat,
    (corners, instances): (&wgpu::Buffer, u32),
    slot: Option<&Slot>,
) {
    let size = [target.width, target.height, 1];
    let view = |label, format| {
        make_texture(device, label, size, 1, SAMPLES, format)
            .create_view(&wgpu::TextureViewDescriptor::default())
    };
    let color = view("program-solid-color", format);
    let depth = view("program-solid-depth", DEPTH_FORMAT);
    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("program-solid"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &color,
            depth_slice: None,
            resolve_target: Some(&target.view),
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Discard,
            },
        })],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &depth,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Clear(1.0),
                store: wgpu::StoreOp::Discard,
            }),
            stencil_ops: None,
        }),
        timestamp_writes: slot.map(Slot::writes),
        occlusion_query_set: None,
        multiview_mask: None,
    });
    if instances == 0 {
        return;
    }
    pass.set_bind_group(0, bind, &[]);
    if let Some(letters) = letters {
        pass.set_bind_group(1, letters, &[]);
    }
    if let Some(dots) = dots {
        pass.set_bind_group(2, dots, &[]);
    }
    pass.set_index_buffer(corners.slice(..), wgpu::IndexFormat::Uint32);
    let count = (corners.size() / 4) as u32;
    for pipe in [&ready.solid, &ready.clear].into_iter().flatten() {
        pass.set_pipeline(pipe);
        pass.draw_indexed(0..count, 0, 0..instances);
    }
}
