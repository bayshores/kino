//! Runs GPU programs (`kino-program`): their pipelines, helper pictures and kept states.
//!
//! This file only knows textures and passes. `compositor/programs.rs` decides what each program
//! reads (the layer, other layers, earlier frames) and when its state moves on.

use std::collections::{BTreeMap, HashMap};
use std::num::NonZeroUsize;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use kino_program::Program;
use lru::LruCache;

mod dots;
mod letters;
mod stage;

pub(crate) use dots::{Flock, Moving, check_count, crowd_cell};
pub(crate) use letters::LetterJob;
pub(crate) use stage::StageJob;

use crate::RenderError;
use crate::flow_gpu::FlowStore;
use crate::fluid_gpu::Fluid;
use crate::gpu_context::{RenderTarget, block_on_simple};

/// Compiled programs kept per compositor.
const KEPT_PROGRAMS: usize = 64;
/// Bytes of simulation states kept per compositor, oldest out first.
const KEPT_STATE_BYTES: u64 = 384 * 1024 * 1024;
/// Bytes of earlier frames kept per compositor, and the most one ring of them takes: longer ones
/// hold smaller frames.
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

/// Bindings that hold several pictures: the earlier frames, and each picture's motion.
const ARRAYS: [u32; 2] = [8, 14];

/// A place through a perspective, as WGSL lays a `mat3x3f` out: three columns of four.
pub(crate) type Warp = [[f32; 4]; 3];

/// Mirrors `KinoFrame` in kino-program's prelude.
#[repr(C)]
#[derive(Debug, Copy, Clone, Pod, Zeroable)]
pub(crate) struct ProgramFrame {
    pub res: [f32; 4],
    pub size: [f32; 4],
    pub axes: [f32; 4],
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
    pub in_canvas: [Warp; 4],
    pub in_local: [Warp; 4],
    pub params: [[f32; 4]; kino_program::MAX_PARAMS],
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
    ready: LruCache<(String, wgpu::TextureFormat), Arc<ReadyProgram>>,
    helpers: Helpers,
    letters: letters::LetterStore,
    dots: dots::DotStore,
    sims: HashMap<u64, Sim>,
    clock: u64,
    pasts: Vec<(u64, Past)>,
    fluid: Option<Fluid>,
    /// Made when a program first reads motion.
    flows: Option<FlowStore>,
    /// Made when a program first asks for light, focus or shutter.
    stage: Option<stage::StageStore>,
}

/// The earlier frames `before()` reads: a ring of pictures, each on a fixed beat of the clock, so
/// the next output frame reuses all but the newest.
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

fn color_pass<'a>(
    enc: &'a mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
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
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    })
    .forget_lifetime()
}

impl ProgramStore {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let two = wgpu::TextureViewDimension::D2;
        let mut entries = frame_entries().to_vec();
        entries.extend((2..16).map(|binding| {
            let dimension = if ARRAYS.contains(&binding) {
                wgpu::TextureViewDimension::D2Array
            } else {
                two
            };
            texture_entry(binding, dimension, true)
        }));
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
        let array_view = |texture: &wgpu::Texture| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                ..Default::default()
            })
        };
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
        Self {
            blank: empty.create_view(&wgpu::TextureViewDescriptor::default()),
            blank_array: array_view(&empty),
            layout,
            sampler,
            ready: LruCache::new(NonZeroUsize::new(KEPT_PROGRAMS).unwrap_or(NonZeroUsize::MIN)),
            dots: dots::DotStore::new(device, &bgl, &letters.bgl),
            letters,
            bgl,
            helpers,
            sims: HashMap::new(),
            clock: 0,
            pasts: Vec::new(),
            fluid: None,
            flows: None,
            stage: None,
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
        let program = kino_program::compile(code)
            .map_err(|e| RenderError::Render(format!("GPU program: {e}")))?;
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("kino-program"),
            source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(program.module.clone())),
        });
        let over = wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING;
        let light = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: over.alpha,
        };
        let full = |entry: &str, format: wgpu::TextureFormat| {
            let names = ["vs_full", entry];
            self.pipeline(device, &module, &self.layout, names, format, None, None)
        };
        let ready = ReadyProgram {
            paint: (!program.has_scatter && !program.has_bend).then(|| full("fs_paint", format)),
            step: program.has_step.then(|| full("fs_step", STATE_FORMAT)),
            step2: program.has_step2.then(|| full("fs_step2", STATE_FORMAT)),
            force: program
                .has_force
                .then(|| full("fs_step_force", STATE_FORMAT)),
            solid: None,
            clear: None,
            place: None,
            stage: None,
            fly: program.has_fly.then(|| {
                let letters = usize::from(program.header.units.is_some());
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("cs_fly"),
                    layout: Some(&self.dots.fly[letters]),
                    module: &module,
                    entry_point: Some("cs_fly"),
                    compilation_options: Default::default(),
                    cache: None,
                })
            }),
            program,
        };
        let ready = if ready.program.has_scatter || ready.program.has_bend {
            let names = if ready.program.has_scatter {
                ["vs_dots", "fs_dots_solid", "fs_dots_clear"]
            } else {
                ["vs_mesh", "fs_mesh_solid", "fs_mesh_clear"]
            };
            let add = ready.program.header.add;
            let letters = ready.program.header.units.is_some();
            let stage = (ready.program.header.light.any()).then(|| {
                let blend = if add { light } else { over };
                self.stage_pipes(device, &module, &ready.program, format, blend)
            });
            let layout = if ready.program.has_fly {
                &self.dots.draw[usize::from(letters)]
            } else if letters {
                &self.letters.layout
            } else {
                &self.layout
            };
            ReadyProgram {
                solid: (!add && stage.is_none()).then(|| {
                    self.pipeline(
                        device,
                        &module,
                        layout,
                        [names[0], names[1]],
                        format,
                        None,
                        Some(true),
                    )
                }),
                clear: stage.is_none().then(|| {
                    self.pipeline(
                        device,
                        &module,
                        layout,
                        [names[0], names[2]],
                        format,
                        Some(if add { light } else { over }),
                        Some(false),
                    )
                }),
                stage,
                place: letters.then(|| {
                    let names = ["vs_full", "fs_place"];
                    let format = wgpu::TextureFormat::Rgba32Float;
                    self.pipeline(device, &module, layout, names, format, None, None)
                }),
                ..ready
            }
        } else {
            ready
        };
        if let Some(problem) = block_on_simple(scope.pop()) {
            return Err(RenderError::Render(format!("GPU program: {problem}")));
        }
        let ready = Arc::new(ready);
        self.ready.put(key, ready.clone());
        Ok(ready)
    }

    /// `solid`: `None` for a full-frame pass, or whether a 3D pass writes depth.
    #[allow(clippy::too_many_arguments)]
    fn pipeline(
        &self,
        device: &wgpu::Device,
        module: &wgpu::ShaderModule,
        layout: &wgpu::PipelineLayout,
        [vertex, fragment]: [&str; 2],
        format: wgpu::TextureFormat,
        blend: Option<wgpu::BlendState>,
        solid: Option<bool>,
    ) -> wgpu::RenderPipeline {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(fragment),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module,
                entry_point: Some(vertex),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: solid.map(|writes| wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(writes),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: if solid.is_some() { SAMPLES } else { 1 },
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some(fragment),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        })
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
        entries.extend(flat.iter().enumerate().map(|(i, view)| {
            let binding = i as u32 + 2;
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
        let mut pass = color_pass(enc, target.0);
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
        let long = layer.width.max(layer.height).max(1);
        let shrink = (EDGE_GRID as f32 / long as f32).min(1.0);
        let w = ((layer.width as f32 * shrink).round() as u32).max(1);
        let h = ((layer.height as f32 * shrink).round() as u32).max(1);
        let cells = wgpu::TextureFormat::Rgba32Float;
        let make = |label| {
            make_texture(device, label, [w, h, 1], 1, 1, cells)
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        let (mut from, mut to) = (make("program-edge-a"), make("program-edge-b"));
        let unit = units_per_pixel / shrink;
        let grid = |jump: u32| [w as f32, h as f32, jump as f32, unit];
        self.helper(
            device,
            queue,
            enc,
            ("fs_edge_start", grid(0)),
            &layer.view,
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
        let done = make_texture(device, "program-edge", [w, h, 1], 1, 1, STATE_FORMAT)
            .create_view(&wgpu::TextureViewDescriptor::default());
        self.helper(
            device,
            queue,
            enc,
            ("fs_edge_done", grid(0)),
            &from,
            (&done, STATE_FORMAT),
        );
        done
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
    /// `tick` afterwards: a jump back returns to the nearest kept copy.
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
        if sim.tick > tick {
            sim.looks_back = true;
            let back = sim.kept.range(..=tick).next_back();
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

    /// Keeps a copy of the state for later jumps back: every `second` ticks, and the last few of
    /// a state that is read a little behind.
    pub(crate) fn keep_copy(
        &self,
        device: &wgpu::Device,
        enc: &mut wgpu::CommandEncoder,
        sim: &mut Sim,
        second: i64,
    ) {
        let whole = sim.tick % second == 0;
        if !(whole || sim.looks_back) || sim.kept.contains_key(&sim.tick) {
            return;
        }
        let old = sim.tick - RECENT_TICKS;
        sim.kept
            .retain(|tick, _| *tick % second == 0 || *tick > old);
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
        frame: &wgpu::BindGroup,
        letters: Option<&wgpu::BindGroup>,
        sim: &mut Sim,
        moving: &Moving,
    ) {
        if let Some(fly) = &ready.fly {
            let crowds = ready.program.crowds;
            let groups = (frame, letters);
            dots::step(
                &mut self.dots,
                device,
                enc,
                fly,
                groups,
                sim,
                crowds,
                moving,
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
) {
    let mut pass = color_pass(enc, target);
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
    (vertices, instances): (u32, u32),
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
        timestamp_writes: None,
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
    for pipe in [&ready.solid, &ready.clear].into_iter().flatten() {
        pass.set_pipeline(pipe);
        pass.draw(0..vertices, 0..instances);
    }
}
