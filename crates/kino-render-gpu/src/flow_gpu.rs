//! Measures how a picture moved between two moments, for `flow()` in GPU programs.
//!
//! Motion lives on a fixed clock (`FLOW_RATE` ticks a second) and a fixed grid that depends on the
//! scene, so its size does not change with the output's. Each tick compares only its own two
//! pictures, never the answer before it, so a tick is the same however a frame is reached.

use crate::gpu_context::RenderTarget;

/// Pictures compared per second. `flow()` is the way moved in one such tick.
pub(crate) const FLOW_RATE: f64 = 30.0;
/// The motion grid's longest side, in cells.
const GRID: f32 = 480.0;
/// The search starts on a grid whose short side is still at least this many cells.
const COARSEST: u32 = 12;
/// Rounds of the search on each grid, and on the finest one, which costs the most.
const ROUNDS: u32 = 4;
const FINE_ROUNDS: u32 = 2;
/// Programs whose motion is kept, longest unused out first. One takes 1.4 MB for each kept
/// picture and 1 MB for each measured one: at most 40 MB when it reads four inputs.
const KEPT_PROGRAMS: usize = 6;
/// Ticks kept for each program, farthest out first: `step` and `paint` may stand on neighbors.
const KEPT_TICKS: usize = 4;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// One moment of a picture, with its smaller copies, largest first.
type Picture = Vec<wgpu::TextureView>;

/// The motion of one tick: a layer per picture, and which of them are measured.
struct Measured {
    tick: i64,
    have: u32,
    texture: wgpu::Texture,
}

/// What is kept for one program: recent pictures and the motion between them.
#[derive(Default)]
pub(crate) struct Moves {
    pictures: Vec<(u32, i64, Option<Picture>)>,
    measured: Vec<Measured>,
}

impl Moves {
    pub(crate) fn has_picture(&self, source: u32, tick: i64) -> bool {
        self.pictures
            .iter()
            .any(|(s, t, _)| (*s, *t) == (source, tick))
    }

    /// The motion measured for `tick`, one bit per picture.
    pub(crate) fn have(&self, tick: i64) -> u32 {
        self.measured
            .iter()
            .find(|m| m.tick == tick)
            .map_or(0, |m| m.have)
    }

    /// Keeps a picture; `None` when there was nothing to see at that tick.
    pub(crate) fn keep(&mut self, source: u32, tick: i64, picture: Option<Picture>) {
        let mine = |(s, ..): &&(u32, i64, _)| *s == source;
        if self.pictures.iter().filter(mine).count() >= KEPT_TICKS {
            let far = self.pictures.iter().filter(mine).map(|(_, t, _)| *t);
            if let Some(far) = far.max_by_key(|t| t.abs_diff(tick)) {
                self.pictures.retain(|(s, t, _)| (*s, *t) != (source, far));
            }
        }
        self.pictures.push((source, tick, picture));
    }

    fn picture(&self, source: u32, tick: i64) -> Option<&Picture> {
        self.pictures
            .iter()
            .find(|(s, t, _)| (*s, *t) == (source, tick))
            .and_then(|(.., picture)| picture.as_ref())
    }

    /// Every picture's motion at `tick`, as one array texture.
    pub(crate) fn view(&self, tick: i64) -> Option<wgpu::TextureView> {
        let found = self.measured.iter().find(|m| m.tick == tick)?;
        Some(found.texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        }))
    }
}

/// Working pictures of one grid size.
struct Bench {
    size: [u32; 2],
    slopes: [wgpu::TextureView; 2],
    gathered: [wgpu::TextureView; 2],
    guesses: [wgpu::TextureView; 2],
}

struct Pipes {
    shrink: wgpu::ComputePipeline,
    shrink_linear: wgpu::ComputePipeline,
    half: wgpu::ComputePipeline,
    slopes: wgpu::ComputePipeline,
    gather: wgpu::ComputePipeline,
    solve: wgpu::ComputePipeline,
    done: wgpu::ComputePipeline,
}

pub(crate) struct FlowStore {
    pipes: Pipes,
    sampler: wgpu::Sampler,
    /// No motion: what the coarsest grid starts from.
    rest: wgpu::TextureView,
    /// For the last grid size used, finest first.
    benches: Vec<Bench>,
    kept: Vec<(u64, Moves)>,
}

fn texture(device: &wgpu::Device, [width, height]: [u32; 2], layers: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("program-flow"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: layers,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

fn picture(device: &wgpu::Device, size: [u32; 2]) -> wgpu::TextureView {
    texture(device, size, 1).create_view(&wgpu::TextureViewDescriptor::default())
}

/// The grids of a scene, finest first.
fn grids(scene: [f32; 2]) -> Vec<[u32; 2]> {
    let share = GRID / scene[0].max(scene[1]).max(1.0);
    let mut size = scene.map(|v| ((v * share).round() as u32).max(1));
    let mut out = vec![size];
    while size[0].min(size[1]) >= COARSEST * 2 {
        size = size.map(|v| v.div_ceil(2));
        out.push(size);
    }
    out
}

/// Runs one shader over every cell of a `size` grid. `views` are its textures by binding number.
fn run(
    device: &wgpu::Device,
    pass: &mut wgpu::ComputePass<'_>,
    pipe: &wgpu::ComputePipeline,
    sampler: &wgpu::Sampler,
    views: &[(u32, &wgpu::TextureView)],
    size: [u32; 2],
) {
    let mut entries = vec![wgpu::BindGroupEntry {
        binding: 0,
        resource: wgpu::BindingResource::Sampler(sampler),
    }];
    entries.extend(views.iter().map(|(binding, view)| wgpu::BindGroupEntry {
        binding: *binding,
        resource: wgpu::BindingResource::TextureView(view),
    }));
    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("program-flow-bg"),
        layout: &pipe.get_bind_group_layout(0),
        entries: &entries,
    });
    pass.set_pipeline(pipe);
    pass.set_bind_group(0, &bind, &[]);
    pass.dispatch_workgroups(size[0].div_ceil(8), size[1].div_ceil(8), 1);
}

fn begin(enc: &mut wgpu::CommandEncoder) -> wgpu::ComputePass<'_> {
    enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
        label: Some("program-flow"),
        timestamp_writes: None,
    })
}

impl FlowStore {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("program-flow"),
            source: wgpu::ShaderSource::Wgsl(include_str!("flow_passes.wgsl").into()),
        });
        let pipe = |entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        Self {
            pipes: Pipes {
                shrink: pipe("cs_shrink"),
                shrink_linear: pipe("cs_shrink_linear"),
                half: pipe("cs_half"),
                slopes: pipe("cs_slopes"),
                gather: pipe("cs_gather"),
                solve: pipe("cs_solve"),
                done: pipe("cs_done"),
            },
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("program-flow-sampler"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            rest: picture(device, [1, 1]),
            benches: Vec::new(),
            kept: Vec::new(),
        }
    }

    /// Takes out what is kept for `key`, or an empty set.
    pub(crate) fn take(&mut self, key: u64) -> Moves {
        match self.kept.iter().position(|(k, _)| *k == key) {
            Some(i) => self.kept.remove(i).1,
            None => Moves::default(),
        }
    }

    pub(crate) fn put(&mut self, key: u64, moves: Moves) {
        self.kept.retain(|(k, _)| *k != key);
        self.kept.push((key, moves));
        if self.kept.len() > KEPT_PROGRAMS {
            self.kept.remove(0);
        }
    }

    /// A drawn layer as the small pictures the search compares.
    pub(crate) fn shrink(
        &self,
        device: &wgpu::Device,
        enc: &mut wgpu::CommandEncoder,
        layer: &RenderTarget,
        scene: [f32; 2],
        linear: bool,
    ) -> Picture {
        let mut pass = begin(enc);
        let mut out: Picture = Vec::new();
        for size in grids(scene) {
            let to = picture(device, size);
            let (pipe, from) = match out.last() {
                Some(larger) => (&self.pipes.half, larger),
                None if linear => (&self.pipes.shrink_linear, &layer.view),
                None => (&self.pipes.shrink, &layer.view),
            };
            let views = [(1, from), (4, &to)];
            run(device, &mut pass, pipe, &self.sampler, &views, size);
            out.push(to);
        }
        out
    }

    /// Measures the motion of picture `source` between `tick - 1` and `tick`, both kept already.
    /// It is zero when either has nothing to see. `sources` is how many pictures the program has.
    pub(crate) fn measure(
        &mut self,
        device: &wgpu::Device,
        enc: &mut wgpu::CommandEncoder,
        moves: &mut Moves,
        (source, sources): (u32, u32),
        tick: i64,
        scene: [f32; 2],
    ) {
        let sizes = grids(scene);
        if self.benches.first().map(|b| b.size) != sizes.first().copied() {
            let two = |size| [picture(device, size), picture(device, size)];
            self.benches = sizes
                .iter()
                .map(|&size| Bench {
                    size,
                    slopes: two(size),
                    gathered: two(size),
                    guesses: two(size),
                })
                .collect();
        }
        if !moves.measured.iter().any(|m| m.tick == tick) {
            if moves.measured.len() >= KEPT_TICKS {
                let far = moves.measured.iter().map(|m| m.tick);
                let far = far.max_by_key(|t| t.abs_diff(tick));
                moves.measured.retain(|m| Some(m.tick) != far);
            }
            // New textures are zero: no motion.
            moves.measured.push(Measured {
                tick,
                have: 0,
                texture: texture(device, sizes[0], sources),
            });
        }
        let pair = moves
            .picture(source, tick)
            .cloned()
            .zip(moves.picture(source, tick - 1).cloned());
        let Some(slot) = moves.measured.iter_mut().find(|m| m.tick == tick) else {
            return;
        };
        slot.have |= 1 << source;
        let Some((now, then)) = pair else {
            return;
        };
        let mut pass = begin(enc);
        let mut guess = &self.rest;
        for (level, bench) in self.benches.iter().enumerate().rev() {
            let rounds = if level == 0 { FINE_ROUNDS } else { ROUNDS };
            let (now, then) = (&now[level], &then[level]);
            let [a, b] = &bench.slopes;
            let [ga, gb] = &bench.gathered;
            for round in 0..rounds {
                let to = &bench.guesses[round as usize % 2];
                let views = [(1, now), (2, then), (3, guess), (4, a), (5, b)];
                let (pipes, sampler, size) = (&self.pipes, &self.sampler, bench.size);
                run(device, &mut pass, &pipes.slopes, sampler, &views, size);
                let views = [(1, a), (2, b), (4, ga), (5, gb)];
                run(device, &mut pass, &pipes.gather, sampler, &views, size);
                let views = [(1, ga), (2, gb), (4, to)];
                run(device, &mut pass, &pipes.solve, sampler, &views, size);
                guess = to;
            }
        }
        let out = slot.texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2),
            base_array_layer: source,
            array_layer_count: Some(1),
            ..Default::default()
        });
        let views = [(1, &now[0]), (2, &then[0]), (3, guess), (4, &out)];
        run(
            device,
            &mut pass,
            &self.pipes.done,
            &self.sampler,
            &views,
            sizes[0],
        );
    }
}
