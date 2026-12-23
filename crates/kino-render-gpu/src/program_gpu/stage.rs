//! Sun, shadows, focus and shutter for programs that draw dots or surfaces.
//!
//! One draw of a frame: the shadow map from the sun, then the solid things, the layer's plane that
//! catches shadows, and the see-through things. An open shutter averages several such draws, each a
//! little later. Focus draws what is behind the place in focus, in it and nearer as three parts, and
//! lays each, blurred once, over the one behind: so what an edge or a near blur reveals is there.

use std::collections::HashMap;

use kino_program::Light;

use super::{
    DEPTH_FORMAT, ProgramFrame, ProgramStore, ProgramViews, ReadyProgram, SAMPLES, Slot, Warp,
    Watch, build::see_through, color_pass, make_texture,
};
use crate::RenderError;
use crate::gpu_context::{GpuContext, RenderTarget};

const SOFT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const BLUR: wgpu::TextureFormat = wgpu::TextureFormat::Rg16Float;
const TILE: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;
const NUMBER: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;
/// Sides of the shadow map in texels: for pictures up to `SMALL` pixels long, and larger ones.
const MAP_SIDES: [u32; 2] = [2_048, 3_072];
const SMALL: f32 = 1_280.0;
/// How deep and how high the shadow map reaches from the layer's plane, in scene heights.
const MAP_SPAN: [f32; 2] = [-1.2, 0.6];
/// The most draws one frame with an open shutter is made of, and how far things move between two.
const MOST_DRAWS: u32 = 24;
const PIXELS_A_DRAW: f32 = 3.0;
/// The most corners all draws of one frame have together, over every pass.
const MOST_CORNERS: u64 = 96_000_000;

/// The level of the shadow map that holds the highest thing around each part of it, so pixels no
/// shadow can reach cost next to nothing. A part is 16 texels wide.
const TOPS_LEVEL: u32 = 4;

/// Mirrors `KStage` in kino-program's stage.wgsl.
#[repr(C)]
#[derive(Debug, Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct StageFrame {
    map: [f32; 4],
    span: [f32; 4],
    focus: [f32; 4],
    open: [f32; 4],
}

/// One program's pipelines for these passes.
pub(crate) struct StagePipes {
    cast: Option<wgpu::RenderPipeline>,
    catch: Option<wgpu::RenderPipeline>,
    solid: Option<wgpu::RenderPipeline>,
    clear: wgpu::RenderPipeline,
    reach: Option<wgpu::RenderPipeline>,
}

/// What the passes share: layouts, the full-frame passes and the last shadow map.
pub(crate) struct StageStore {
    compare: wgpu::Sampler,
    none: ShadowMap,
    /// The shadow map, by its side; one is kept and drawn over by the next program.
    map: Option<(u32, ShadowMap)>,
    shader: wgpu::ShaderModule,
    pipes: HashMap<(&'static str, wgpu::TextureFormat, Onto), wgpu::RenderPipeline>,
}

/// One frame of one program.
pub(crate) struct StageJob<'a> {
    pub ready: &'a ReadyProgram,
    pub frame: &'a ProgramFrame,
    pub views: &'a ProgramViews,
    pub letters: Option<&'a wgpu::BindGroup>,
    pub dots: Option<&'a wgpu::BindGroup>,
    /// Corners and copies.
    pub draw: (&'a wgpu::Buffer, u32),
    /// The layer's id and name, and the effect: whose time the passes count as.
    pub who: ((&'a str, &'a str), &'a str),
    pub scene_h: f32,
    /// Seconds the shutter is open.
    pub open: f32,
}

impl StageJob<'_> {
    fn slot(&self, watch: &mut Watch) -> Option<Slot> {
        watch.slot(self.who.0, self.who.1, false)
    }
}

/// Depths from the sun, the level with the highest things, and all levels to read.
#[derive(Clone)]
struct ShadowMap {
    depth: wgpu::TextureView,
    tops: wgpu::TextureView,
    all: wgpu::TextureView,
}

impl ShadowMap {
    fn new(device: &wgpu::Device, side: u32) -> Self {
        let size = [side, side, 1];
        let levels = TOPS_LEVEL + 1;
        let map = make_texture(device, "program-shadow-map", size, levels, 1, DEPTH_FORMAT);
        let level = |level| {
            map.create_view(&wgpu::TextureViewDescriptor {
                base_mip_level: level,
                mip_level_count: Some(1),
                ..Default::default()
            })
        };
        Self {
            depth: level(0),
            tops: level(TOPS_LEVEL),
            all: map.create_view(&wgpu::TextureViewDescriptor::default()),
        }
    }
}

/// How a full-frame pass treats what its target holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Onto {
    Clear,
    /// Adds a draw's share; the first starts from nothing.
    Sum {
        first: bool,
    },
    Over,
    /// Light adds up, what it covers does not.
    Light,
}

impl Onto {
    fn blend(self) -> Option<wgpu::BlendState> {
        let over = wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING;
        let add = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        match self {
            Self::Clear => None,
            Self::Sum { .. } => Some(wgpu::BlendState {
                color: add,
                alpha: add,
            }),
            Self::Over => Some(over),
            Self::Light => Some(wgpu::BlendState { color: add, ..over }),
        }
    }
}

/// What these passes read besides the program's own pictures.
pub(super) fn bind_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let seen = wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT;
    let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: seen,
        ty,
        count: None,
    };
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("program-stage-bgl"),
        entries: &[
            entry(
                0,
                wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
            ),
            entry(
                1,
                wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Depth,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
            ),
            entry(
                2,
                wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
            ),
        ],
    })
}

impl StageStore {
    fn new(device: &wgpu::Device) -> Self {
        Self {
            compare: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("program-shadow-sampler"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                compare: Some(wgpu::CompareFunction::LessEqual),
                // Metal picks a level by itself here; the others hold no shadow.
                lod_max_clamp: 0.0,
                ..Default::default()
            }),
            none: ShadowMap::new(device, 1 << TOPS_LEVEL),
            map: None,
            shader: device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("program-stage-passes"),
                source: wgpu::ShaderSource::Wgsl(include_str!("../stage_passes.wgsl").into()),
            }),
            pipes: HashMap::new(),
        }
    }

    fn map(&mut self, device: &wgpu::Device, side: u32) -> ShadowMap {
        match &self.map {
            Some((kept, map)) if *kept == side => map.clone(),
            _ => {
                let map = ShadowMap::new(device, side);
                self.map = Some((side, map.clone()));
                map
            }
        }
    }

    fn bind(
        &self,
        ctx: &GpuContext,
        bgl: &wgpu::BindGroupLayout,
        frame: &StageFrame,
        map: &ShadowMap,
    ) -> wgpu::BindGroup {
        let buffer = uniform(ctx, bytemuck::bytes_of(frame));
        ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("program-stage-bg"),
            layout: bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&map.all),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.compare),
                },
            ],
        })
    }

    /// Runs a full-frame pass of `stage_passes.wgsl` over `pictures` (binding, picture).
    fn pass(
        &mut self,
        ctx: &GpuContext,
        enc: &mut wgpu::CommandEncoder,
        (entry, set): (&'static str, Option<[f32; 4]>),
        pictures: &[(u32, &wgpu::TextureView)],
        targets: &[(&wgpu::TextureView, wgpu::TextureFormat)],
        onto: Onto,
    ) {
        let device = &ctx.device;
        // A pass that writes depths has only that one target.
        let deep = targets[0].1 == DEPTH_FORMAT;
        let colors = if deep { &[] } else { targets };
        let pipe = self
            .pipes
            .entry((entry, targets[0].1, onto))
            .or_insert_with(|| {
                let formats: Vec<_> = colors
                    .iter()
                    .map(|(_, format)| {
                        Some(wgpu::ColorTargetState {
                            format: *format,
                            blend: onto.blend(),
                            write_mask: wgpu::ColorWrites::ALL,
                        })
                    })
                    .collect();
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(entry),
                    layout: None,
                    vertex: wgpu::VertexState {
                        module: &self.shader,
                        entry_point: Some("vs_pass"),
                        compilation_options: Default::default(),
                        buffers: &[],
                    },
                    primitive: wgpu::PrimitiveState::default(),
                    depth_stencil: deep.then_some(wgpu::DepthStencilState {
                        format: DEPTH_FORMAT,
                        depth_write_enabled: Some(true),
                        depth_compare: Some(wgpu::CompareFunction::Always),
                        stencil: Default::default(),
                        bias: Default::default(),
                    }),
                    multisample: wgpu::MultisampleState::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: &self.shader,
                        entry_point: Some(entry),
                        compilation_options: Default::default(),
                        targets: &formats,
                    }),
                    multiview_mask: None,
                    cache: None,
                })
            });
        let buffer = set.map(|set| uniform(ctx, bytemuck::bytes_of(&set)));
        let mut entries = Vec::new();
        if let Some(buffer) = &buffer {
            entries.push(wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            });
        }
        entries.extend(pictures.iter().map(|(binding, view)| wgpu::BindGroupEntry {
            binding: *binding,
            resource: wgpu::BindingResource::TextureView(view),
        }));
        let group = match entry {
            "fs_nearest" => 1,
            "fs_tops" => 2,
            _ => 0,
        };
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(entry),
            layout: &pipe.get_bind_group_layout(group),
            entries: &entries,
        });
        let keep = !matches!(onto, Onto::Clear | Onto::Sum { first: true });
        let attachments: Vec<_> = colors
            .iter()
            .map(|(view, _)| Some(attachment(view, None, keep)))
            .collect();
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(entry),
            color_attachments: &attachments,
            depth_stencil_attachment: deep.then(|| depth_to(targets[0].0, wgpu::StoreOp::Store)),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipe);
        pass.set_bind_group(group, &bind, &[]);
        pass.draw(0..3, 0..1);
    }
}

fn uniform(ctx: &GpuContext, bytes: &[u8]) -> wgpu::Buffer {
    let buffer = ctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("program-stage-frame"),
        size: bytes.len() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    ctx.queue.write_buffer(&buffer, 0, bytes);
    buffer
}

fn attachment<'a>(
    view: &'a wgpu::TextureView,
    resolve: Option<&'a wgpu::TextureView>,
    keep: bool,
) -> wgpu::RenderPassColorAttachment<'a> {
    wgpu::RenderPassColorAttachment {
        view,
        depth_slice: None,
        resolve_target: resolve,
        ops: wgpu::Operations {
            load: if keep {
                wgpu::LoadOp::Load
            } else {
                wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
            },
            store: if resolve.is_some() {
                wgpu::StoreOp::Discard
            } else {
                wgpu::StoreOp::Store
            },
        },
    }
}

fn through(warp: &Warp, x: f32, y: f32) -> Option<[f32; 2]> {
    let at = |i: usize| warp[0][i] * x + warp[1][i] * y + warp[2][i];
    (at(2) > 1e-5).then(|| [at(0) / at(2), at(1) / at(2)])
}

/// The part of the layer's plane the shadow map covers: everything on the canvas, at every height
/// of the map, slid along the light onto the plane.
fn map_over(frame: &ProgramFrame, sun: [f32; 3], scene_h: f32) -> ([f32; 4], [f32; 2]) {
    let lens = frame.shape[2];
    let low = MAP_SPAN[0] * scene_h;
    let high = (MAP_SPAN[1] * scene_h).min(0.8 * lens);
    let far = 3.0 * scene_h * (frame.res[0] / frame.res[1]).max(1.0);
    let (mut from, mut to) = ([f32::MAX; 2], [f32::MIN; 2]);
    for (x, y) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
        // A corner beyond the horizon of a tilted layer: as far as the map goes.
        let uv = through(&frame.to_local, x, y).unwrap_or([x * 1e3 - 500.0, y * 1e3 - 500.0]);
        for z in [low, high] {
            for i in 0..2 {
                let at = ((uv[i] - 0.5) * frame.size[i]).clamp(-far, far) * (lens - z) / lens
                    - sun[i] / sun[2] * z;
                from[i] = from[i].min(at);
                to[i] = to[i].max(at);
            }
        }
    }
    let map = [from[0], from[1], to[0] - from[0], to[1] - from[1]];
    (map, [low, high - low])
}

/// How many draws show a move of `far` pixels without gaps, when each goes over its corners
/// `passes` times.
fn draws_for(far: f32, (vertices, instances): (u32, u32), passes: u64) -> u32 {
    let corners = (u64::from(vertices) * u64::from(instances) * passes).max(1);
    let most = (MOST_CORNERS / corners).clamp(1, u64::from(MOST_DRAWS)) as u32;
    ((far / PIXELS_A_DRAW).ceil() as u32).clamp(1, most)
}

fn msaa(
    device: &wgpu::Device,
    target: &RenderTarget,
    format: wgpu::TextureFormat,
) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("program-stage-samples"),
            size: wgpu::Extent3d {
                width: target.width,
                height: target.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: SAMPLES,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

/// The pipelines of a program that asks for any of it.
pub(super) fn pipes(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    program: &kino_program::Program,
    [pictures, letters, dots, stage]: [&wgpu::BindGroupLayout; 4],
    format: wgpu::TextureFormat,
) -> StagePipes {
    let light: &Light = &program.header.light;
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("program-stage-layout"),
        bind_group_layouts: &[
            Some(pictures),
            program.header.units.map(|_| letters),
            program.has_fly.then_some(dots),
            Some(stage),
        ],
        immediate_size: 0,
    });
    let over = wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING;
    let target = |format, blend| {
        Some(wgpu::ColorTargetState {
            format,
            blend,
            write_mask: wgpu::ColorWrites::ALL,
        })
    };
    let make = |[vertex, fragment]: [&str; 2],
                targets: &[Option<wgpu::ColorTargetState>],
                depth: Option<bool>,
                samples: u32,
                topology| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(fragment),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module,
                entry_point: Some(vertex),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology,
                ..Default::default()
            },
            depth_stencil: depth.map(|writes| wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(writes),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: samples,
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some(fragment),
                compilation_options: Default::default(),
                targets,
            }),
            multiview_mask: None,
            cache: None,
        })
    };
    let faces = wgpu::PrimitiveTopology::TriangleList;
    let drawn = |entries, blend, writes| {
        let mut targets = vec![target(format, Some(blend))];
        if light.focus.is_some() {
            targets.push(target(BLUR, Some(over)));
        }
        make(entries, &targets, Some(writes), SAMPLES, faces)
    };
    let shadow = light.casts();
    StagePipes {
        cast: shadow.then(|| make(["vs_cast", "fs_cast"], &[], Some(true), 1, faces)),
        catch: shadow.then(|| drawn(["vs_catch", "fs_catch"], over, false)),
        solid: (!program.header.add).then(|| drawn(["vs_stage", "fs_stage_solid"], over, true)),
        clear: drawn(
            ["vs_stage", "fs_stage_clear"],
            see_through(program.header.add),
            false,
        ),
        reach: (light.shutter > 0.0).then(|| {
            let most = wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Max,
            };
            let blend = wgpu::BlendState {
                color: most,
                alpha: most,
            };
            make(
                ["vs_reach", "fs_reach"],
                &[target(SOFT, Some(blend))],
                None,
                1,
                wgpu::PrimitiveTopology::PointList,
            )
        }),
    }
}

impl ProgramStore {
    /// Draws one frame of a lit, focused or blurred program into `target`.
    pub(crate) fn draw_stage(
        &mut self,
        ctx: &GpuContext,
        enc: &mut wgpu::CommandEncoder,
        job: &StageJob<'_>,
        target: &RenderTarget,
        format: wgpu::TextureFormat,
    ) -> Result<(), RenderError> {
        let device = &ctx.device;
        let Some(pipes) = job.ready.stage.as_ref() else {
            return Err(RenderError::Render("it asks for no light".to_string()));
        };
        if job.draw.1 == 0 {
            color_pass(enc, &target.view, None);
            return Ok(());
        }
        let header = &job.ready.program.header;
        let light = &header.light;
        let side = MAP_SIDES[usize::from(target.width.max(target.height) as f32 > SMALL)];
        let sun = light.toward(false);
        let (map, [low, high]) = map_over(job.frame, sun, job.scene_h);
        let texel = map[2].max(map[3]) / side as f32;
        // Edges soften with height, up to a tenth of the scene.
        let wide = (0.35 * job.scene_h * (0.02 + 0.5 * light.soft) / sun[2])
            .min(0.1 * job.scene_h)
            .max(3.0 * texel);
        let pixels = job.scene_h * job.frame.misc[1];
        let [mut focus, strength] = light.focus.unwrap_or([0.0; 2]);
        if let Some(i) = header.params.iter().position(|p| p.name == "focus") {
            focus = job.frame.params[i][0];
        }
        let widest = 0.045 * pixels;
        let mut stage = StageFrame {
            map,
            span: [low, high, texel, wide],
            focus: [focus, 0.07 * strength * pixels, widest, 0.0],
            open: [0.5 * job.open, 0.0, 0.0, 0.0],
        };

        let bind = self.bind(device, &ctx.queue, job.frame, job.views);
        let watch = &mut self.watch;
        let bgl = &self.stage_bgl;
        let store = (self.stage).get_or_insert_with(|| StageStore::new(device));
        let none = store.none.clone();
        let shadow_map = pipes.cast.as_ref().map(|_| store.map(device, side));
        let groups = |pass: &mut wgpu::RenderPass<'_>, stage: &wgpu::BindGroup| {
            pass.set_bind_group(0, &bind, &[]);
            if let Some(letters) = job.letters {
                pass.set_bind_group(1, letters, &[]);
            }
            if let Some(dots) = job.dots {
                pass.set_bind_group(2, dots, &[]);
            }
            pass.set_bind_group(3, stage, &[]);
            pass.set_index_buffer(job.draw.0.slice(..), wgpu::IndexFormat::Uint32);
        };
        let corners = (job.draw.0.size() / 4) as u32;

        let draws = match &pipes.reach {
            Some(pipe) if job.open > 0.0 => {
                let still = store.bind(ctx, bgl, &stage, &none);
                let size = [1, 1, 1];
                let one = make_texture(device, "program-reach", size, 1, 1, SOFT);
                let view = one.create_view(&wgpu::TextureViewDescriptor::default());
                let slot = job.slot(watch);
                {
                    let mut pass = color_pass(enc, &view, slot.as_ref());
                    pass.set_pipeline(pipe);
                    groups(&mut pass, &still);
                    // One corner tells how a dot moves; a surface bends, so all of its corners.
                    let some = if job.ready.program.has_bend {
                        corners
                    } else {
                        1
                    };
                    pass.draw_indexed(0..some, 0, 0..job.draw.1);
                }
                // The largest is found in short numbers, which blend, and read in whole ones.
                let whole = make_texture(device, "program-reach-read", size, 1, 1, NUMBER);
                let to = whole.create_view(&wgpu::TextureViewDescriptor::default());
                let to = [(&to, NUMBER)];
                store.pass(ctx, enc, ("fs_show", None), &[(2, &view)], &to, Onto::Clear);
                {
                    let parts = if light.focus.is_some() { 3 } else { 1 };
                    let passes = 2 * parts + u64::from(pipes.cast.is_some());
                    draws_for(read_one(ctx, enc, &whole)?, (corners, job.draw.1), passes)
                }
            }
            _ => 1,
        };

        let samples = msaa(device, target, format);
        let depths = msaa(device, target, DEPTH_FORMAT);
        let blurs = light.focus.map(|_| msaa(device, target, BLUR));
        let blank = |size: [u32; 2], format| {
            let size = [size[0], size[1], 1];
            make_texture(device, "program-stage", size, 1, 1, format)
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        let full = [target.width, target.height];
        let focused = light.focus.is_some();
        // Without a focus everything is one part.
        let parts: &[f32] = if focused { &[1.0, 2.0, 3.0] } else { &[0.0] };
        // Several draws add up in a deep picture; a single one goes straight on.
        let deep = if draws > 1 { SOFT } else { format };
        let kept: Vec<_> = parts
            .iter()
            .map(|_| (blank(full, deep), focused.then(|| blank(full, BLUR))))
            .collect();
        let once = (draws > 1).then(|| (blank(full, format), blank(full, BLUR)));

        for index in 0..draws {
            stage.open[1] = ((index as f32 + 0.5) / draws as f32 - 0.5) * job.open;
            if let (Some(pipe), Some(map)) = (&pipes.cast, &shadow_map) {
                let cast = store.bind(ctx, bgl, &stage, &none);
                let slot = job.slot(watch);
                {
                    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("program-cast"),
                        color_attachments: &[],
                        depth_stencil_attachment: Some(depth_to(&map.depth, wgpu::StoreOp::Store)),
                        timestamp_writes: slot.as_ref().map(Slot::writes),
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    pass.set_pipeline(pipe);
                    groups(&mut pass, &cast);
                    pass.draw_indexed(0..corners, 0, 0..job.draw.1);
                }
                let parts = side >> TOPS_LEVEL;
                let one = blank([parts; 2], TILE);
                let from = [(0, &map.depth)];
                let to = [(&one, TILE)];
                store.pass(ctx, enc, ("fs_tops", None), &from, &to, Onto::Clear);
                let around = (wide / stage.map[2].min(stage.map[3]) * parts as f32).ceil() + 1.0;
                let set = Some([around, 0.0, 0.0, 0.0]);
                let to = [(&map.tops, DEPTH_FORMAT)];
                let from = [(2, &one)];
                store.pass(ctx, enc, ("fs_tops_around", set), &from, &to, Onto::Clear);
            }
            for (part, (color, blur)) in parts.iter().zip(&kept) {
                stage.focus[3] = *part;
                let lit = store.bind(ctx, bgl, &stage, shadow_map.as_ref().unwrap_or(&none));
                let (to, to_blur) = match &once {
                    Some((color, blur)) => (color, Some(blur)),
                    None if focused => (color, blur.as_ref()),
                    None => (&target.view, None),
                };
                let slot = job.slot(watch);
                {
                    let mut colors = vec![Some(attachment(&samples, Some(to), false))];
                    if let Some(blurs) = &blurs {
                        colors.push(Some(attachment(blurs, None, false)));
                    }
                    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("program-stage"),
                        color_attachments: &colors,
                        depth_stencil_attachment: Some(depth_to(&depths, wgpu::StoreOp::Discard)),
                        timestamp_writes: slot.as_ref().map(Slot::writes),
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    groups(&mut pass, &lit);
                    if let Some(solid) = &pipes.solid {
                        pass.set_pipeline(solid);
                        pass.draw_indexed(0..corners, 0, 0..job.draw.1);
                    }
                    if let Some(catch) = &pipes.catch {
                        pass.set_pipeline(catch);
                        pass.draw(0..3, 0..1);
                    }
                    pass.set_pipeline(&pipes.clear);
                    pass.draw_indexed(0..corners, 0, 0..job.draw.1);
                }
                if let (Some(blurs), Some(flat)) = (&blurs, to_blur) {
                    let from = [(0, blurs)];
                    let to = [(flat, BLUR)];
                    store.pass(ctx, enc, ("fs_nearest", None), &from, &to, Onto::Clear);
                }
                if once.is_some() {
                    let share = [0.0, 0.0, 1.0 / draws as f32, 0.0];
                    let onto = Onto::Sum { first: index == 0 };
                    let mut add = |from, to, format| {
                        let set = Some(share);
                        store.pass(
                            ctx,
                            enc,
                            ("fs_share", set),
                            &[(2, from)],
                            &[(to, format)],
                            onto,
                        );
                    };
                    add(to, color, SOFT);
                    if let (Some(from), Some(blur)) = (to_blur, blur) {
                        add(from, blur, BLUR);
                    }
                }
            }
        }

        let out = [(&target.view, format)];
        if !focused {
            if once.is_some() {
                let from = [(2, &kept[0].0)];
                store.pass(ctx, enc, ("fs_show", None), &from, &out, Onto::Clear);
            }
            return Ok(());
        }
        let tile = (widest.ceil() as u32).next_multiple_of(2).max(2);
        let set = [widest, tile as f32, 1.0, f32::from(u8::from(header.add))];
        let half = full.map(|side| side.div_ceil(2));
        let (small, small_blur) = (blank(half, SOFT), blank(half, BLUR));
        let tiles = full.map(|side| side.div_ceil(tile));
        let (tile_one, tile_all) = (blank(tiles, TILE), blank(tiles, TILE));
        for (index, (color, blur)) in kept.iter().enumerate() {
            let Some(blur) = blur else { continue };
            let mut run = |entry, set, pictures: &[_], targets: &[_], onto| {
                store.pass(ctx, enc, (entry, set), pictures, targets, onto);
            };
            let to = [(&small, SOFT), (&small_blur, BLUR)];
            let from = [(2, color), (3, blur)];
            run("fs_small", None, &from, &to, Onto::Clear);
            let to = [(&tile_one, TILE)];
            let from = [(5, &small_blur)];
            run("fs_tile", Some(set), &from, &to, Onto::Clear);
            let to = [(&tile_all, TILE)];
            run("fs_around", None, &[(2, &tile_one)], &to, Onto::Clear);
            let onto = match (index, header.add) {
                (0, _) => Onto::Clear,
                (_, false) => Onto::Over,
                (_, true) => Onto::Light,
            };
            let from = [
                (2, color),
                (3, blur),
                (4, &small),
                (5, &small_blur),
                (6, &tile_all),
            ];
            run("fs_gather", Some(set), &from, &out, onto);
        }
        Ok(())
    }
}

fn depth_to(
    view: &wgpu::TextureView,
    store: wgpu::StoreOp,
) -> wgpu::RenderPassDepthStencilAttachment<'_> {
    wgpu::RenderPassDepthStencilAttachment {
        view,
        depth_ops: Some(wgpu::Operations {
            load: wgpu::LoadOp::Clear(1.0),
            store,
        }),
        stencil_ops: None,
    }
}

/// Reads the number in a one-pixel `NUMBER` picture, which ends the work so far.
fn read_one(
    ctx: &GpuContext,
    enc: &mut wgpu::CommandEncoder,
    from: &wgpu::Texture,
) -> Result<f32, RenderError> {
    Ok(read_pixel(ctx, enc, from, [0, 0])?[0])
}

/// Reads one pixel of a picture of 32-bit numbers (those it has no channel for are 0), which ends
/// the work so far.
pub(super) fn read_pixel(
    ctx: &GpuContext,
    enc: &mut wgpu::CommandEncoder,
    from: &wgpu::Texture,
    [x, y]: [u32; 2],
) -> Result<[f32; 4], RenderError> {
    let device = &ctx.device;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("program-reach-read"),
        size: 256,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            origin: wgpu::Origin3d { x, y, z: 0 },
            ..from.as_image_copy()
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: Some(1),
            },
        },
        wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    let next = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("kino-program-stage"),
    });
    ctx.queue
        .submit(Some(std::mem::replace(enc, next).finish()));
    let slice = buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |done| {
        let _ = tx.send(done);
    });
    let failed = |e: String| RenderError::Render(format!("reading back a measurement: {e}"));
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|e| failed(e.to_string()))?;
    rx.recv()
        .map_err(|e| failed(e.to_string()))?
        .map_err(|e| failed(e.to_string()))?;
    let mapped = slice
        .get_mapped_range()
        .map_err(|e| failed(e.to_string()))?;
    Ok(bytemuck::pod_read_unaligned(&mapped[..16]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_takes_as_many_draws_as_its_fastest_thing_needs() {
        assert_eq!(draws_for(0.0, (6, 40_000), 2), 1);
        assert_eq!(draws_for(30.0, (6, 40_000), 2), 10);
        assert_eq!(draws_for(900.0, (6, 40_000), 2), MOST_DRAWS);
        // A million dots get fewer, so no frame draws more than `MOST_CORNERS`.
        assert_eq!(draws_for(900.0, (6, 1_000_000), 2), 8);
    }
}
