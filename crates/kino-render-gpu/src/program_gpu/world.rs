//! A drawn place with depth (`fn solid`): one ray for every pixel finds what is there, a second
//! pass lights it, and a third draws the pixels on an edge again with more rays. Layers that stand
//! in the place are hidden by what is nearer, pixel by pixel.

use std::sync::Arc;

use kino_geom::camera::{CAMERA_MOST_BLUR_PX, Lens};
use wgpu::util::DeviceExt;

use super::{ProgramFrame, ProgramStore, ProgramViews, STATE_FORMAT, Slot, color_pass};
use super::{make_texture, texture_entry};
use crate::RenderError;
use crate::gpu_context::{GpuContext, RenderTarget};

/// The most layers whose shadows and reflections a place shows (`cards` in world.wgsl).
pub(crate) const MAX_CARDS: usize = 8;

/// The eye that looks into a place: where it is, its three directions, and in `eye[3]` how far in
/// front of it a scene pixel is as large as it is on the canvas.
#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct Looking {
    pub eye: [f32; 4],
    pub right: [f32; 4],
    pub down: [f32; 4],
    pub ahead: [f32; 4],
}

/// A flat layer that stands in a place, as `KCard` in world.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct WorldCard {
    /// Its top left corner, and how much of it shows.
    pub corner: [f32; 4],
    pub right: [f32; 4],
    pub down: [f32; 4],
    /// Where it lies in its picture: the corner and the size, 0..1.
    pub shown: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct WorldFrame {
    looking: Looking,
    more: [f32; 4],
    cards: [WorldCard; MAX_CARDS],
    /// The plane of the layer that is put into the place: a point on it, and the way it faces.
    plane: [[f32; 4]; 2],
}

/// What stands in a place: where, and one picture of each.
pub(crate) struct Cards {
    pub cards: Vec<WorldCard>,
    pub pictures: wgpu::TextureView,
}

/// What a layer drawn into a finished place needs to know: how far away the place is at each pixel.
pub(crate) struct World {
    pub looking: Looking,
    depth: Arc<wgpu::Texture>,
    /// The lens it was blurred with, as in `LensFrame`; zeros without one.
    lens: [f32; 4],
    /// How many places each pixel looks at for that blur, and a turn for them.
    looks: [f32; 2],
    /// What the place's own program needs to put a layer into its light and its haze.
    frame: WorldFrame,
    veil: wgpu::RenderPipeline,
    pictures: wgpu::BindGroup,
    cards: wgpu::TextureView,
}

/// How many pictures between passes are kept for the next frame.
const SPARE: usize = 6;

/// What `fs_hide` of world_passes.wgsl reads.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct HideFrame {
    looking: Looking,
    /// The plane of the layer: a point on it, and the way it faces.
    corner: [f32; 4],
    facing: [f32; 4],
    /// The canvas in pixels, pixels for one scene pixel, and how many places a pixel looks at.
    size: [f32; 4],
    /// As in `LensFrame`; zeros without a lens.
    lens: [f32; 4],
    turn: [f32; 4],
}

/// What world_lens.wgsl reads.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct LensFrame {
    looking: Looking,
    /// The distance in focus, how much is blurred that is out of focus by its own distance, the
    /// nearest distance that counts and the most blur, in scene pixels.
    lens: [f32; 4],
    /// The canvas in pixels, pixels for one scene pixel, and a turn for the samples.
    size: [f32; 4],
    /// 1 when the pictures hold linear light, and how many places a pixel looks at.
    how: [f32; 4],
}

pub(super) struct WorldStore {
    pub bgl: wgpu::BindGroupLayout,
    pub layout: wgpu::PipelineLayout,
    hide_bgl: wgpu::BindGroupLayout,
    hide_layout: wgpu::PipelineLayout,
    /// Pictures between passes; one that nobody else holds is free.
    spare: Vec<Arc<wgpu::Texture>>,
    hide: Option<(wgpu::TextureFormat, [wgpu::RenderPipeline; 2])>,
    /// The two passes of the camera's lens.
    lens: Option<(wgpu::TextureFormat, [wgpu::RenderPipeline; 2])>,
    /// Set by whoever wants to know how far away the next place is in the middle of the frame.
    pub measure: Option<Measure>,
}

/// How far away a place is in the middle of the frame.
pub(crate) enum Measure {
    Asked,
    /// The distance, or nothing there.
    Told(Option<f32>),
}

fn uniform_entry() -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding: 0,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

impl WorldStore {
    pub fn new(device: &wgpu::Device, pictures: &wgpu::BindGroupLayout) -> Self {
        let two = wgpu::TextureViewDimension::D2;
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("world-bgl"),
            entries: &[
                uniform_entry(),
                texture_entry(1, two, false),
                texture_entry(2, two, false),
                texture_entry(3, wgpu::TextureViewDimension::D2Array, true),
            ],
        });
        let hide_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("world-hide-bgl"),
            entries: &[
                uniform_entry(),
                texture_entry(1, two, false),
                texture_entry(2, two, false),
            ],
        });
        let layout = |groups: &[Option<&wgpu::BindGroupLayout>]| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("world-layout"),
                bind_group_layouts: groups,
                immediate_size: 0,
            })
        };
        Self {
            layout: layout(&[Some(pictures), Some(&bgl)]),
            hide_layout: layout(&[Some(&hide_bgl)]),
            bgl,
            hide_bgl,
            spare: Vec::new(),
            hide: None,
            lens: None,
            measure: None,
        }
    }

    /// What the passes of a place read: how far away it is, a finished picture, the layers in it.
    fn bind(
        &self,
        device: &wgpu::Device,
        uniforms: &wgpu::Buffer,
        [ground, drawn, cards]: [&wgpu::TextureView; 3],
    ) -> wgpu::BindGroup {
        let view = |binding, view| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(view),
        };
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("world-bg"),
            layout: &self.bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniforms.as_entire_binding(),
                },
                view(1, ground),
                view(2, drawn),
                view(3, cards),
            ],
        })
    }

    /// What a pass over a finished place reads: how far away the place is, and a picture.
    fn bind_two(
        &self,
        device: &wgpu::Device,
        uniforms: &wgpu::Buffer,
        [depth, picture]: [&wgpu::TextureView; 2],
    ) -> wgpu::BindGroup {
        let view = |binding, view| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(view),
        };
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("world-two-bg"),
            layout: &self.hide_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniforms.as_entire_binding(),
                },
                view(1, depth),
                view(2, picture),
            ],
        })
    }

    /// A picture of the frame's size to draw into.
    fn picture(
        &mut self,
        device: &wgpu::Device,
        size: [u32; 3],
        format: wgpu::TextureFormat,
    ) -> Arc<wgpu::Texture> {
        let fits = |t: &Arc<wgpu::Texture>| {
            Arc::strong_count(t) == 1 && t.format() == format && [t.width(), t.height(), 1] == size
        };
        if let Some(at) = self.spare.iter().position(fits) {
            // The one used last goes to the end; the oldest leaves first.
            let found = self.spare.remove(at);
            self.spare.push(found.clone());
            return found;
        }
        let made = Arc::new(make_texture(device, "world-picture", size, 1, 1, format));
        if self.spare.len() >= SPARE {
            self.spare.remove(0);
        }
        self.spare.push(made.clone());
        made
    }
}

fn world_buffer(device: &wgpu::Device, frame: &WorldFrame) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("world-frame"),
        contents: bytemuck::bytes_of(frame),
        usage: wgpu::BufferUsages::UNIFORM,
    })
}

fn wide([x, y, z]: [f32; 3]) -> [f32; 4] {
    [x, y, z, 0.0]
}

/// A pass that draws over what is already in `dest`.
fn over_pass<'a>(
    enc: &'a mut wgpu::CommandEncoder,
    dest: &wgpu::TextureView,
    label: &str,
) -> wgpu::RenderPass<'a> {
    enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: dest,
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
    })
}

/// The passes of one place.
pub(crate) struct WorldPipes {
    ray: wgpu::RenderPipeline,
    light: wgpu::RenderPipeline,
    smooth: wgpu::RenderPipeline,
    /// Puts a layer into the light and the haze of the place.
    veil: wgpu::RenderPipeline,
}

fn pipe(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    [vertex, fragment]: [&str; 2],
    target: wgpu::ColorTargetState,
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
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(fragment),
            compilation_options: Default::default(),
            targets: &[Some(target)],
        }),
        multiview_mask: None,
        cache: None,
    })
}

pub(super) fn pipes(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
) -> WorldPipes {
    let make = |entry, format: wgpu::TextureFormat| {
        pipe(device, module, layout, ["vs_full", entry], format.into())
    };
    let over = wgpu::ColorTargetState {
        format,
        blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
        write_mask: wgpu::ColorWrites::ALL,
    };
    let ((ray, veil), (light, smooth)) = rayon::join(
        || {
            rayon::join(
                || make("fs_world_ray", STATE_32),
                || pipe(device, module, layout, ["vs_full", "fs_world_veil"], over),
            )
        },
        || {
            rayon::join(
                || make("fs_world", format),
                || make("fs_world_smooth", format),
            )
        },
    );
    WorldPipes {
        ray,
        light,
        smooth,
        veil,
    }
}

/// Distances past a few thousand pixels do not fit in half precision.
const STATE_32: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Float;
const _: () = assert!(!matches!(STATE_FORMAT, STATE_32));

impl ProgramStore {
    /// Draws a place into `out` and answers how far away it is.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_world(
        &mut self,
        ctx: &GpuContext,
        enc: &mut wgpu::CommandEncoder,
        pipes: &WorldPipes,
        (frame, views): (&ProgramFrame, &ProgramViews),
        looking: Looking,
        cards: Option<&Cards>,
        // More rays for a pixel on an edge, and the number of its first ray.
        rays: [f32; 2],
        out: &RenderTarget,
        slot: Option<&Slot>,
    ) -> World {
        let device = &ctx.device;
        let known = cards.map_or(&[][..], |c| &c.cards);
        let count = known.len().min(MAX_CARDS);
        let mut world = WorldFrame {
            looking,
            more: [
                rays[0],
                rays[1],
                count as f32,
                1.0 / (looking.eye[3] * frame.misc[1]).max(1e-6),
            ],
            cards: [WorldCard::default(); MAX_CARDS],
            plane: [[0.0; 4]; 2],
        };
        world.cards[..count].copy_from_slice(&known[..count]);
        let uniforms = world_buffer(device, &world);
        let standing = cards.map_or(&self.blank_array, |c| &c.pictures).clone();
        let size = [out.width, out.height, 1];
        let seen = |t: &wgpu::Texture| t.create_view(&wgpu::TextureViewDescriptor::default());
        let kept = self.world.picture(device, size, STATE_32);
        let depth = seen(&kept);
        let drawn =
            (rays[0] >= 1.0).then(|| self.world.picture(device, size, out.texture.format()));
        let pictures = self.bind(device, &ctx.queue, frame, views);
        let bind = |ground: &wgpu::TextureView, drawn: &wgpu::TextureView| {
            self.world
                .bind(device, &uniforms, [ground, drawn, &standing])
        };
        let run = |enc: &mut wgpu::CommandEncoder, pipe, group, target, slot| {
            let mut pass = color_pass(enc, target, slot);
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, &pictures, &[]);
            pass.set_bind_group(1, group, &[]);
            pass.draw(0..3, 0..1);
        };
        let nothing = bind(&self.blank, &self.blank);
        run(enc, &pipes.ray, &nothing, &depth, None);
        let lit = bind(&depth, &self.blank);
        if let Some(drawn) = drawn {
            let drawn = seen(&drawn);
            run(enc, &pipes.light, &lit, &drawn, slot);
            let both = bind(&depth, &drawn);
            run(enc, &pipes.smooth, &both, &out.view, None);
        } else {
            run(enc, &pipes.light, &lit, &out.view, slot);
        }
        World {
            looking,
            depth: kept,
            lens: [0.0; 4],
            looks: [0.0; 2],
            frame: world,
            veil: pipes.veil.clone(),
            pictures,
            cards: standing,
        }
    }

    /// Blurs the finished place in `out` by how far each pixel of it is from the distance the
    /// camera is focused on.
    pub(crate) fn through_lens(
        &mut self,
        device: &wgpu::Device,
        enc: &mut wgpu::CommandEncoder,
        world: &mut World,
        lens: Lens,
        // Pixels for one scene pixel, how many places a pixel looks at and a turn for them, and
        // whether light is linear here.
        (scale, [looks, turn], linear): (f32, [f32; 2], bool),
        out: &RenderTarget,
    ) {
        let format = out.texture.format();
        let store = &mut self.world;
        if store.lens.as_ref().is_none_or(|(made, _)| *made != format) {
            let made = lens_pipes(device, &store.hide_layout, format);
            store.lens = Some((format, made));
        }
        let size = [out.width, out.height, 1];
        let sharp = store.picture(device, size, format);
        let soft = store.picture(device, size, format);
        let Some((_, [spread, calm])) = &store.lens else {
            return;
        };
        world.looks = [looks, turn];
        world.lens = [lens.focus, lens.spread, lens.nearest, CAMERA_MOST_BLUR_PX].map(|v| v as f32);
        let uniforms = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("world-lens-frame"),
            contents: bytemuck::bytes_of(&LensFrame {
                looking: world.looking,
                lens: world.lens,
                size: [out.width as f32, out.height as f32, scale, turn],
                how: [f32::from(u8::from(linear)), looks, 0.0, 0.0],
            }),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let seen = |t: &wgpu::Texture| t.create_view(&wgpu::TextureViewDescriptor::default());
        let (depth, sharp_view, soft_view) = (seen(&world.depth), seen(&sharp), seen(&soft));
        enc.copy_texture_to_texture(
            out.texture.as_image_copy(),
            sharp.as_image_copy(),
            sharp.size(),
        );
        for (pipe, from, to) in [
            (spread, &sharp_view, &soft_view),
            (calm, &soft_view, &out.view),
        ] {
            let bind = store.bind_two(device, &uniforms, [&depth, from]);
            let mut pass = color_pass(enc, to, None);
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, &bind, &[]);
            pass.draw(0..3, 0..1);
        }
    }

    /// Draws `layer`, alone in a picture of the frame's size, over `dest`: in the light and the haze
    /// the place has at that plane.
    pub(crate) fn put_into(
        &mut self,
        device: &wgpu::Device,
        enc: &mut wgpu::CommandEncoder,
        world: &World,
        (corner, facing): ([f32; 3], [f32; 3]),
        (layer, dest): (&RenderTarget, &RenderTarget),
    ) {
        let frame = WorldFrame {
            plane: [wide(corner), wide(facing)],
            ..world.frame
        };
        let uniforms = world_buffer(device, &frame);
        let group = self
            .world
            .bind(device, &uniforms, [&self.blank, &layer.view, &world.cards]);
        let mut pass = over_pass(enc, &dest.view, "world-veil");
        pass.set_pipeline(&world.veil);
        pass.set_bind_group(0, &world.pictures, &[]);
        pass.set_bind_group(1, &group, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Asks for the distance of the next place drawn.
    pub(crate) fn ask_distance(&mut self) {
        self.world.measure = Some(Measure::Asked);
    }

    /// The distance asked for, when a place was drawn since.
    pub(crate) fn told_distance(&mut self) -> Option<f32> {
        match self.world.measure.take() {
            Some(Measure::Told(far)) => far,
            _ => None,
        }
    }

    /// Answers a question asked with `ask_distance`.
    pub(crate) fn tell_distance(
        &mut self,
        ctx: &GpuContext,
        enc: &mut wgpu::CommandEncoder,
        world: &World,
    ) -> Result<(), RenderError> {
        if matches!(self.world.measure, Some(Measure::Asked)) {
            let middle = [world.depth.width() / 2, world.depth.height() / 2];
            let far = super::stage::read_pixel(ctx, enc, &world.depth, middle)?[3];
            self.world.measure = Some(Measure::Told((far > 0.0).then_some(far)));
        }
        Ok(())
    }

    /// Puts `kept` back into `dest` wherever the place is nearer than the plane of the layer that
    /// was just drawn over it.
    pub(crate) fn hide_behind(
        &mut self,
        device: &wgpu::Device,
        enc: &mut wgpu::CommandEncoder,
        world: &World,
        (corner, facing): ([f32; 3], [f32; 3]),
        scale: f32,
        (kept, dest): (&RenderTarget, &RenderTarget),
    ) {
        let format = dest.texture.format();
        let store = &mut self.world;
        if store.hide.as_ref().is_none_or(|(made, _)| *made != format) {
            let made = hide_pipes(device, &store.hide_layout, format);
            store.hide = Some((format, made));
        }
        let Some((_, pipes)) = &store.hide else {
            return;
        };
        let depth = (world.depth).create_view(&wgpu::TextureViewDescriptor::default());
        let uniforms = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("world-hide-frame"),
            contents: bytemuck::bytes_of(&HideFrame {
                looking: world.looking,
                corner: wide(corner),
                facing: wide(facing),
                size: [dest.width as f32, dest.height as f32, scale, world.looks[0]],
                lens: world.lens,
                turn: [world.looks[1], 0.0, 0.0, 0.0],
            }),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let bind = store.bind_two(device, &uniforms, [&depth, &kept.view]);
        let mut pass = over_pass(enc, &dest.view, "world-hide");
        pass.set_bind_group(0, &bind, &[]);
        for pipe in pipes {
            pass.set_pipeline(pipe);
            pass.draw(0..3, 0..1);
        }
    }
}

/// Every pixel gathers what spreads over it, then the grain that leaves is averaged away.
fn lens_pipes(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
) -> [wgpu::RenderPipeline; 2] {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("world-lens"),
        source: wgpu::ShaderSource::Wgsl(include_str!("world_lens.wgsl").into()),
    });
    ["fs_lens", "fs_calm"]
        .map(|entry| pipe(device, &shader, layout, ["vs_lens", entry], format.into()))
}

/// First the layer is taken away where it is hidden, then what was there before comes back.
fn hide_pipes(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
) -> [wgpu::RenderPipeline; 2] {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("world-passes"),
        source: wgpu::ShaderSource::Wgsl(include_str!("world_passes.wgsl").into()),
    });
    let blend = |src_factor, dst_factor| {
        let part = wgpu::BlendComponent {
            src_factor,
            dst_factor,
            operation: wgpu::BlendOperation::Add,
        };
        wgpu::BlendState {
            color: part,
            alpha: part,
        }
    };
    use wgpu::BlendFactor::{One, OneMinusSrcAlpha, Zero};
    [
        ("fs_take", blend(Zero, OneMinusSrcAlpha)),
        ("fs_give", blend(One, One)),
    ]
    .map(|(entry, blend)| {
        let target = wgpu::ColorTargetState {
            format,
            blend: Some(blend),
            write_mask: wgpu::ColorWrites::ALL,
        };
        pipe(device, &shader, layout, ["vs_hide", entry], target)
    })
}
