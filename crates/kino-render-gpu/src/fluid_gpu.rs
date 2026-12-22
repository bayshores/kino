//! Keeps the volume of a liquid that a GPU program pushes with `force()`.
//!
//! A program's velocity is moved along itself and pushed in its own `fs_force` pass; the passes
//! here then add swirl and solve the pressure that keeps the liquid from piling up. Pressure is
//! solved coarse to fine from nothing each step, so only the velocity has to be remembered.

use crate::gpu_context::RenderTarget;

/// Rounds of the pressure solve on each grid, and on the coarsest one.
const ROUNDS: usize = 8;
const COARSE_ROUNDS: usize = 24;
/// Grids get smaller until their short side is under this many cells.
const COARSEST: u32 = 8;

type Bind = (usize, wgpu::BindGroup, [u32; 2]);

/// Numbers of `Fluid::pipes`.
const SWIRL: usize = 0;
const SPREAD: usize = 1;
const HALF: usize = 2;
const GUESS: usize = 3;
const PRESS: usize = 4;
const ENTRIES: [&str; 5] = ["cs_swirl", "cs_spread", "cs_half", "cs_guess", "cs_press"];

/// The working pictures of one grid size and the passes between them, in order.
struct Bench {
    size: [u32; 2],
    swirled: wgpu::TextureView,
    spread: wgpu::TextureView,
    pressure: wgpu::TextureView,
    passes: Vec<Bind>,
}

pub(crate) struct Fluid {
    pipes: Vec<wgpu::ComputePipeline>,
    done: wgpu::RenderPipeline,
    /// For the last grid size used.
    bench: Option<Bench>,
}

fn picture(
    device: &wgpu::Device,
    [width, height]: [u32; 2],
    format: wgpu::TextureFormat,
) -> wgpu::TextureView {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("program-fluid"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    texture.create_view(&wgpu::TextureViewDescriptor::default())
}

fn bind(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    settings: Option<&wgpu::Buffer>,
    views: &[(u32, &wgpu::TextureView)],
) -> wgpu::BindGroup {
    let settings = settings.map(|buffer| wgpu::BindGroupEntry {
        binding: 0,
        resource: buffer.as_entire_binding(),
    });
    let views = views.iter().map(|(binding, view)| wgpu::BindGroupEntry {
        binding: *binding,
        resource: wgpu::BindingResource::TextureView(view),
    });
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("program-fluid-bg"),
        layout,
        entries: &settings.into_iter().chain(views).collect::<Vec<_>>(),
    })
}

impl Fluid {
    pub(crate) fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("program-fluid"),
            source: wgpu::ShaderSource::Wgsl(include_str!("fluid_passes.wgsl").into()),
        });
        let pipes = ENTRIES.map(|entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        });
        let done = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("fs_done"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_full"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_done"),
                compilation_options: Default::default(),
                targets: &[Some(format.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        Self {
            pipes: pipes.into(),
            done,
            bench: None,
        }
    }

    fn bench(&self, device: &wgpu::Device, size: [u32; 2]) -> Bench {
        let one = |size| picture(device, size, wgpu::TextureFormat::R32Float);
        let two = |size| picture(device, size, wgpu::TextureFormat::Rg32Float);
        let swirled = picture(device, size, wgpu::TextureFormat::Rgba16Float);
        let mut sizes = vec![size];
        let mut next = size;
        while next[0].min(next[1]) >= COARSEST * 2 {
            next = next.map(|v| v.div_ceil(2));
            sizes.push(next);
        }
        let spreads: Vec<_> = sizes.iter().map(|&s| two(s)).collect();
        let mut passes = Vec::new();
        let mut add = |pipe: usize, views: &[(u32, &wgpu::TextureView)], size| {
            let layout = self.pipes[pipe].get_bind_group_layout(0);
            passes.push((pipe, bind(device, &layout, None, views), size));
        };
        add(SPREAD, &[(1, &swirled), (4, &spreads[0])], size);
        for level in 1..sizes.len() {
            let views = [(1, &spreads[level - 1]), (4, &spreads[level])];
            add(HALF, &views, sizes[level]);
        }
        // New pictures are zero: the coarsest grid starts from no pressure.
        let mut pressure = one([1, 1]);
        for (level, &size) in sizes.iter().enumerate().rev() {
            let pair = [one(size), one(size)];
            add(GUESS, &[(2, &pressure), (5, &pair[0])], size);
            let coarsest = level + 1 == sizes.len();
            let rounds = if coarsest { COARSE_ROUNDS } else { ROUNDS };
            for round in 0..rounds {
                let (from, to) = (&pair[round % 2], &pair[(round + 1) % 2]);
                add(PRESS, &[(1, &spreads[level]), (2, from), (5, to)], size);
            }
            let [even, odd] = pair;
            pressure = if rounds % 2 == 0 { even } else { odd };
        }
        let spread = spreads.into_iter().next().expect("one grid");
        Bench {
            size,
            swirled,
            spread,
            pressure,
            passes,
        }
    }

    /// Reads a pushed velocity `from` and writes the one that keeps its volume into `to`.
    pub(crate) fn settle(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        (from, to): (&RenderTarget, &RenderTarget),
        (swirl, seconds): (f32, f32),
    ) {
        let size = [from.width, from.height];
        let bench = match self.bench.take() {
            Some(bench) if bench.size == size => bench,
            _ => self.bench(device, size),
        };
        // One of its own for each step: steps share a submit, which would only see the last write.
        let settings = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("program-fluid-settings"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(
            &settings,
            0,
            bytemuck::cast_slice(&[swirl, seconds, 0.0, 0.0]),
        );
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("program-fluid"),
            timestamp_writes: None,
        });
        let first = bind(
            device,
            &self.pipes[SWIRL].get_bind_group_layout(0),
            Some(&settings),
            &[(1, &from.view), (3, &bench.swirled)],
        );
        let first = [(SWIRL, first, size)];
        for (pipe, bind, [width, height]) in first.iter().chain(&bench.passes) {
            pass.set_pipeline(&self.pipes[*pipe]);
            pass.set_bind_group(0, bind, &[]);
            pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
        }
        drop(pass);
        let last = bind(
            device,
            &self.done.get_bind_group_layout(0),
            None,
            &[
                (1, &bench.spread),
                (2, &bench.pressure),
                (6, &bench.swirled),
            ],
        );
        crate::program_gpu::draw_full(enc, &self.done, &last, &to.view, None);
        self.bench = Some(bench);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu_context::GpuContext;

    const SIZE: usize = 96;

    /// Settles a velocity given for each cell and reads it back.
    fn settled(ctx: &GpuContext, velocity: impl Fn(f32, f32) -> [f32; 4]) -> Vec<[f32; 4]> {
        let make = || {
            RenderTarget::new(
                &ctx.device,
                SIZE as u32,
                SIZE as u32,
                wgpu::TextureFormat::Rgba16Float,
                "fluid-test",
            )
        };
        let (from, to) = (make(), make());
        let cells: Vec<u8> = (0..SIZE * SIZE)
            .flat_map(|i| velocity((i % SIZE) as f32, (i / SIZE) as f32))
            .flat_map(|v| half::f16::from_f32(v).to_le_bytes())
            .collect();
        // Eight bytes a cell; 96 cells make 768, which is already a multiple of 256.
        let layout = wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(SIZE as u32 * 8),
            rows_per_image: None,
        };
        ctx.queue.write_texture(
            from.texture.as_image_copy(),
            &cells,
            layout,
            from.texture.size(),
        );
        let mut enc = ctx.device.create_command_encoder(&Default::default());
        Fluid::new(&ctx.device, wgpu::TextureFormat::Rgba16Float).settle(
            &ctx.device,
            &ctx.queue,
            &mut enc,
            (&from, &to),
            (0.0, 1.0 / 60.0),
        );
        let buffer = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (SIZE * SIZE * 8) as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let into = wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout,
        };
        enc.copy_texture_to_buffer(to.texture.as_image_copy(), into, to.texture.size());
        ctx.queue.submit(Some(enc.finish()));
        buffer.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        let _ = ctx.device.poll(wgpu::PollType::wait_indefinitely());
        let bytes = buffer
            .slice(..)
            .get_mapped_range()
            .expect("mapped")
            .to_vec();
        let (cells, _) = bytes.as_chunks::<8>();
        let number = |c: &[u8; 8], i: usize| half::f16::from_le_bytes([c[i], c[i + 1]]).to_f32();
        cells
            .iter()
            .map(|c| [0, 2, 4, 6].map(|i| number(c, i)))
            .collect()
    }

    #[test]
    fn a_settled_liquid_keeps_its_volume_and_goes_around_walls() {
        let ctx = GpuContext::new().expect("a GPU");
        let bump = |x: f32, y: f32| (-((x - 48.0).powi(2) + (y - 48.0).powi(2)) / 200.0).exp();
        let spread = |v: &[[f32; 4]]| {
            let mut most = 0.0_f32;
            for y in 20..76 {
                for x in 20..76 {
                    let at = |x: usize, y: usize| v[y * SIZE + x];
                    let out = at(x + 1, y)[0] - at(x - 1, y)[0] + at(x, y + 1)[1] - at(x, y - 1)[1];
                    most = most.max(out.abs() * 0.5);
                }
            }
            most
        };
        // A burst away from the middle would tear a hole: nothing of it may stay.
        let burst = |x: f32, y: f32| {
            let push = bump(x, y) * 10.0;
            [(x - 48.0) * push, (y - 48.0) * push, 0.0, 0.0]
        };
        let before: Vec<_> = (0..SIZE * SIZE)
            .map(|i| burst((i % SIZE) as f32, (i / SIZE) as f32))
            .collect();
        let after = settled(&ctx, burst);
        let (was, is) = (spread(&before), spread(&after));
        assert!(is < was * 0.1, "{was} became {is}");
        // Settling again and again never adds speed, at an edge least of all.
        let mut again = settled(&ctx, |x, y| {
            if x < 60.0 && y < 40.0 {
                [0.0, -10.0, 0.0, 0.0]
            } else {
                [0.0; 4]
            }
        });
        let energy = |v: &[[f32; 4]]| v.iter().map(|v| v[0] * v[0] + v[1] * v[1]).sum::<f32>();
        for _ in 0..12 {
            let next = settled(&ctx, |x, y| again[y as usize * SIZE + x as usize]);
            let (was, is) = (energy(&again), energy(&next));
            assert!(is < was * 1.002, "{was} became {is}");
            again = next;
        }
        // A turning liquid already keeps its volume, so it stays as it is.
        let turning = |x: f32, y: f32| {
            let push = bump(x, y) * 10.0;
            [-(y - 48.0) * push, (x - 48.0) * push, 0.0, 0.0]
        };
        let after = settled(&ctx, turning)[48 * SIZE + 58];
        assert!((after[1] - turning(58.0, 48.0)[1]).abs() < 2.0, "{after:?}");
        // A stream meets a block: still inside it, faster beside it.
        let block = |x: f32, y: f32| {
            let solid = (40.0..56.0).contains(&x) && (32.0..64.0).contains(&y);
            [100.0, 0.0, 0.0, if solid { 1.0 } else { 0.0 }]
        };
        let after = settled(&ctx, block);
        assert_eq!(after[48 * SIZE + 48][0], 0.0);
        assert!(
            after[70 * SIZE + 48][0] > 105.0,
            "{:?}",
            after[70 * SIZE + 48]
        );
    }
}
