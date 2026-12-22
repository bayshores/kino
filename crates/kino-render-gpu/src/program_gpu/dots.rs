//! Dots that remember (`fn fly`): the buffers they live in and the passes that find their
//! neighbors and keep solid ones apart.
//!
//! A program's own `cs_fly` moves every dot from one buffer into the next; the passes here (in
//! `dots_passes.wgsl`) sort the dots by cell for `crowd` before it, and solve who touches whom for
//! `//! solid`, `floor` and `walls` after it. Every pass writes only its own dot and reads
//! neighbors in sorted order, so the same dots always end up in the same place.

use bytemuck::{Pod, Zeroable};
use kino_program::{Bumps, MAX_CROWD, MAX_FLYING, MAX_SOLID_LETTERS, Program};
use wgpu::util::{BufferInitDescriptor, DeviceExt};

use super::ink::{InkStore, Solid};
use super::{Sim, Slot};
use crate::RenderError;

/// Bytes one dot remembers: `KKept` in kino-program's fly.wgsl.
pub(super) const KEPT_BYTES: u64 = 128;
/// Dots a neighbor search can tell apart: a key holds 16 bits of cell and 16 of dot.
const MOST_KEYS: u32 = 65_535;
/// Keys one workgroup sorts on its own.
const RUN: u32 = 1_024;
/// Entries of the cell list: where each of its 65,536 cells starts, then where it ends.
const CELL_ENTRIES: u32 = 131_072;
/// Rounds in which touching dots push each other apart. A lone floor needs only a few.
const ROUNDS: usize = 10;
const FLOOR_ROUNDS: usize = 2;
/// The scene's long side holds this many cells of `crowd`.
const CROWD_CELLS: f32 = 64.0;
/// Farther than any dot: where a floor or a wall is that is not there.
const NEVER: f32 = 1e8;

const ENTRIES: [(&str, &[u32]); 11] = [
    ("cs_clear", &[4, 5]),
    ("cs_biggest", &[0, 2, 5]),
    ("cs_key", &[0, 2, 3, 5]),
    ("cs_sort_run", &[1, 3]),
    ("cs_sort_far", &[0, 1, 3]),
    ("cs_ranges", &[0, 3, 4]),
    ("cs_gather", &[0, 2, 3, 6]),
    ("cs_bodies", &[0, 2, 7, 8]),
    ("cs_solve", &[0, 3, 4, 5, 7, 8, 9]),
    ("cs_speeds", &[0, 7, 8, 10]),
    ("cs_done", &[0, 2, 3, 4, 5, 7, 8, 10]),
];
const CLEAR: usize = 0;
const BIGGEST: usize = 1;
const KEY: usize = 2;
const SORT_RUN: usize = 3;
const SORT_FAR: usize = 4;
const RANGES: usize = 5;
const GATHER: usize = 6;
const BODIES: usize = 7;
const SOLVE: usize = 8;
const SPEEDS: usize = 9;
const DONE: usize = 10;

/// Mirrors `Settings` in dots_passes.wgsl.
#[repr(C)]
#[derive(Debug, Copy, Clone, Pod, Zeroable)]
pub(super) struct Settings {
    pub count: u32,
    keys: u32,
    piles: u32,
    spare: u32,
    dt: f32,
    side: f32,
    solid: f32,
    bounce: f32,
    friction: f32,
    floor_at: f32,
    left: f32,
    right: f32,
}

/// The dots of one simulation, now and as room for the next step.
pub(crate) struct Flock {
    pub now: wgpu::Buffer,
    pub spare: wgpu::Buffer,
}

/// What moving dots need besides their program's own pictures.
pub(crate) struct Moving {
    pub count: u32,
    pub seconds: f32,
    /// The side of a neighbor cell, in scene units.
    pub cell: f32,
    pub bumps: Bumps,
    /// Where the floor, the left and the right wall are; nothing where there is none.
    pub floor: Option<f32>,
    pub walls: Option<[f32; 2]>,
    /// The ink of solid letters, and what they land on. Without it every dot is round or a box.
    pub ink: Option<Solid>,
}

/// The working buffers for one number of dots.
pub(super) struct Bench {
    pub room: u32,
    pub settings: wgpu::Buffer,
    /// By binding, from 3 on.
    pub lists: Vec<wgpu::Buffer>,
    /// The sorting passes in order: pipeline, what it reads, workgroups.
    sort: Vec<(usize, wgpu::BindGroup, u32)>,
}

pub(super) struct DotStore {
    /// To draw remembered dots, and to move them; the second of each pair brings letters.
    pub draw: [wgpu::PipelineLayout; 2],
    pub fly: [wgpu::PipelineLayout; 2],
    pub draw_bgl: wgpu::BindGroupLayout,
    fly_bgl: wgpu::BindGroupLayout,
    blank: wgpu::Buffer,
    /// Built when a program first needs neighbors or a floor.
    pipes: Vec<wgpu::ComputePipeline>,
    /// For the last number of dots used.
    bench: Option<Bench>,
    /// Built when letters are first solid.
    ink: Option<InkStore>,
}

pub(super) fn list(device: &wgpu::Device, bytes: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("program-dots"),
        size: bytes.max(KEPT_BYTES),
        usage: wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::COPY_SRC
            | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// How much room `count` dots get: the next power of two, so a text being typed rarely grows it.
fn room_for(count: u32) -> u32 {
    count.max(64).next_power_of_two()
}

impl Flock {
    /// New buffers are zero, which is a dot before its first step.
    pub(super) fn new(device: &wgpu::Device, count: u32) -> Self {
        let bytes = u64::from(room_for(count)) * KEPT_BYTES;
        Self {
            now: list(device, bytes),
            spare: list(device, bytes),
        }
    }

    /// Makes room for more dots, which start as new ones.
    fn grow(&mut self, device: &wgpu::Device, enc: &mut wgpu::CommandEncoder, count: u32) {
        if u64::from(count) * KEPT_BYTES > self.now.size() {
            let old = std::mem::replace(self, Self::new(device, count));
            enc.copy_buffer_to_buffer(&old.now, 0, &self.now, 0, old.now.size());
        }
    }

    pub(super) fn copy(&self, device: &wgpu::Device, enc: &mut wgpu::CommandEncoder) -> Self {
        let now = list(device, self.now.size());
        enc.copy_buffer_to_buffer(&self.now, 0, &now, 0, now.size());
        // A kept moment is only read, so it needs no second buffer.
        Self {
            spare: now.clone(),
            now,
        }
    }

    /// Goes back to a kept moment, or to before the first step.
    pub(super) fn return_to(&self, enc: &mut wgpu::CommandEncoder, kept: Option<&Self>) {
        let from = kept.map_or(0, |kept| {
            enc.copy_buffer_to_buffer(&kept.now, 0, &self.now, 0, kept.now.size());
            kept.now.size()
        });
        if from < self.now.size() {
            enc.clear_buffer(&self.now, from, None);
        }
    }
}

fn storage(
    binding: u32,
    stages: wgpu::ShaderStages,
    read_only: bool,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: stages,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

pub(super) fn group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    buffers: &[(u32, &wgpu::Buffer)],
) -> wgpu::BindGroup {
    let entries: Vec<_> = buffers
        .iter()
        .map(|(binding, buffer)| wgpu::BindGroupEntry {
            binding: *binding,
            resource: buffer.as_entire_binding(),
        })
        .collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("program-dots-bg"),
        layout,
        entries: &entries,
    })
}

/// The passes that sort `keys` numbers: pipeline, run length, distance, workgroups.
fn sorting(keys: u32) -> Vec<(usize, [u32; 4], u32)> {
    let mut out = vec![(SORT_RUN, [2, 0, 0, 0], keys / RUN)];
    let mut span = RUN * 2;
    while span <= keys {
        let mut jump = span / 2;
        while jump >= RUN {
            out.push((SORT_FAR, [span, jump, 0, 0], (keys / 2).div_ceil(256)));
            jump /= 2;
        }
        out.push((SORT_RUN, [span, 0, 0, 0], keys / RUN));
        span *= 2;
    }
    out
}

impl DotStore {
    pub(super) fn new(
        device: &wgpu::Device,
        frame: &wgpu::BindGroupLayout,
        letters: &wgpu::BindGroupLayout,
    ) -> Self {
        let make = |label, entries: &[wgpu::BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some(label),
                entries,
            })
        };
        let seen = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let work = wgpu::ShaderStages::COMPUTE;
        let draw_bgl = make("program-dots-draw-bgl", &[storage(0, seen, true)]);
        let fly_bgl = make(
            "program-dots-fly-bgl",
            &[0, 1, 2, 3].map(|binding| storage(binding, work, binding != 1)),
        );
        let layouts = |last: &wgpu::BindGroupLayout| {
            [None, Some(letters)].map(|letters| {
                device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("program-dots-layout"),
                    bind_group_layouts: &[Some(frame), letters, Some(last)],
                    immediate_size: 0,
                })
            })
        };
        Self {
            draw: layouts(&draw_bgl),
            fly: layouts(&fly_bgl),
            draw_bgl,
            fly_bgl,
            blank: list(device, KEPT_BYTES),
            pipes: Vec::new(),
            bench: None,
            ink: None,
        }
    }

    /// What the draw passes read of the dots.
    pub(super) fn shown(&self, device: &wgpu::Device, dots: &wgpu::Buffer) -> wgpu::BindGroup {
        group(device, &self.draw_bgl, &[(0, dots)])
    }

    fn prepare(&mut self, device: &wgpu::Device, count: u32) {
        if self.pipes.is_empty() {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("program-dots"),
                source: wgpu::ShaderSource::Wgsl(include_str!("dots_passes.wgsl").into()),
            });
            let pipe = |(entry, _): (&str, &[u32])| {
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(entry),
                    layout: None,
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    cache: None,
                })
            };
            self.pipes = ENTRIES.map(pipe).into();
        }
        let room = room_for(count).max(RUN);
        if self.bench.as_ref().is_some_and(|b| b.room == room) {
            return;
        }
        let settings = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("program-dots-settings"),
            size: std::mem::size_of::<Settings>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Only up to `MOST_KEYS` dots are ever sorted; more of them have a floor and nothing else.
        let sorted = room.min(MOST_KEYS.next_power_of_two());
        let bytes = [
            sorted * 4,
            CELL_ENTRIES * 4,
            4,
            sorted * 32,
            room * 64,
            room * 16,
            room * 16,
            room * 16,
        ];
        let lists: Vec<_> = bytes.map(|b| list(device, u64::from(b))).into();
        let sort = sorting(sorted)
            .into_iter()
            .map(|(pipe, stage, groups)| {
                let stage = device.create_buffer_init(&BufferInitDescriptor {
                    label: Some("program-dots-stage"),
                    contents: bytemuck::bytes_of(&stage),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
                let mut buffers = vec![(1, &stage), (3, &lists[0])];
                if pipe == SORT_FAR {
                    buffers.push((0, &settings));
                }
                let layout = self.pipes[pipe].get_bind_group_layout(0);
                (pipe, group(device, &layout, &buffers), groups)
            })
            .collect();
        self.bench = Some(Bench {
            room,
            settings,
            lists,
            sort,
        });
    }

    /// Runs `passes` over the dots in `kept`. `flip` swaps the two lists the solver works between.
    fn run(
        &self,
        device: &wgpu::Device,
        enc: &mut wgpu::CommandEncoder,
        kept: &wgpu::Buffer,
        settings: Settings,
        passes: &[(usize, bool)],
        timestamp_writes: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        let Some(bench) = &self.bench else {
            return;
        };
        // Steps share a submit, which would only see the last write, so each brings its own copy.
        let own = device.create_buffer_init(&BufferInitDescriptor {
            label: Some("program-dots-settings"),
            contents: bytemuck::bytes_of(&settings),
            usage: wgpu::BufferUsages::COPY_SRC,
        });
        enc.copy_buffer_to_buffer(&own, 0, &bench.settings, 0, own.size());
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("program-dots"),
            timestamp_writes,
        });
        for &(pipe, flip) in passes {
            if pipe == SORT_RUN {
                for (pipe, bind, groups) in &bench.sort {
                    pass.set_pipeline(&self.pipes[*pipe]);
                    pass.set_bind_group(0, bind, &[]);
                    pass.dispatch_workgroups(*groups, 1, 1);
                }
                continue;
            }
            let buffers: Vec<_> = ENTRIES[pipe]
                .1
                .iter()
                .map(|&binding| {
                    let buffer = match binding {
                        0 => &bench.settings,
                        2 => kept,
                        8 if flip => &bench.lists[6],
                        9 if flip => &bench.lists[5],
                        n => &bench.lists[n as usize - 3],
                    };
                    (binding, buffer)
                })
                .collect();
            let layout = self.pipes[pipe].get_bind_group_layout(0);
            let bind = group(device, &layout, &buffers);
            pass.set_pipeline(&self.pipes[pipe]);
            pass.set_bind_group(0, &bind, &[]);
            let groups = match pipe {
                CLEAR => CELL_ENTRIES / 256,
                KEY => settings.keys / 64,
                _ => settings.count.div_ceil(64),
            };
            pass.dispatch_workgroups(groups, 1, 1);
        }
    }
}

/// The cells `crowd` looks through, for a scene this long.
pub(crate) fn crowd_cell(long: f32) -> f32 {
    long / CROWD_CELLS
}

/// Refuses more dots than a program can move.
pub(crate) fn check_count(program: &Program, count: u32) -> Result<(), RenderError> {
    let bumps = program.header.bumps;
    if let Some(units) = program.header.units.filter(|_| bumps.solid > 0.0) {
        if count <= MAX_SOLID_LETTERS {
            return Ok(());
        }
        return Err(RenderError::Render(format!(
            "{count} {}; `//! solid` keeps at most {MAX_SOLID_LETTERS} apart",
            units.name()
        )));
    }
    let looks = program.crowds || bumps.solid > 0.0;
    let most = if looks { MAX_CROWD } else { MAX_FLYING };
    // A layer's grid of dots rounds up a little past the number its program asks for.
    let slack = match (&program.header.units, looks) {
        (Some(_), _) => most,
        (None, true) => MOST_KEYS,
        (None, false) => room_for(most),
    };
    if count <= slack {
        return Ok(());
    }
    let why = if looks {
        " when they look at each other (`crowd`, `//! solid`)"
    } else {
        ""
    };
    Err(RenderError::Render(format!(
        "{count} dots; `fly` moves at most {most}{why}"
    )))
}

/// The kept numbers of every dot, back from the GPU.
#[cfg(test)]
pub(super) fn read(ctx: &crate::gpu_context::GpuContext, dots: &wgpu::Buffer) -> Vec<[f32; 32]> {
    let back = ctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: dots.size(),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut enc = ctx.device.create_command_encoder(&Default::default());
    enc.copy_buffer_to_buffer(dots, 0, &back, 0, dots.size());
    ctx.queue.submit(Some(enc.finish()));
    back.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    let _ = ctx.device.poll(wgpu::PollType::wait_indefinitely());
    let bytes = back.slice(..).get_mapped_range().expect("mapped").to_vec();
    bytemuck::pod_collect_to_vec(&bytes)
}

/// Moves every dot of `sim` on by one step.
#[allow(clippy::too_many_arguments)]
pub(super) fn step(
    store: &mut DotStore,
    device: &wgpu::Device,
    enc: &mut wgpu::CommandEncoder,
    fly: &wgpu::ComputePipeline,
    (frame, letters): (&wgpu::BindGroup, Option<&wgpu::BindGroup>),
    sim: &mut Sim,
    crowds: bool,
    moving: &Moving,
    slot: Option<&Slot>,
) {
    let Some(flock) = &mut sim.flock else {
        return;
    };
    flock.grow(device, enc, moving.count);
    let bumps = moving.bumps;
    let meets = bumps.solid > 0.0;
    if crowds || bumps.any() {
        store.prepare(device, moving.count);
    }
    let sorted = store
        .bench
        .as_ref()
        .map_or(0, |b| b.room.min(MOST_KEYS.next_power_of_two()));
    let settings = Settings {
        count: moving.count,
        keys: sorted,
        piles: u32::from(moving.floor.is_some()),
        spare: 0,
        dt: moving.seconds,
        side: moving.cell,
        solid: bumps.solid,
        bounce: bumps.bounce,
        friction: bumps.friction,
        floor_at: moving.floor.unwrap_or(NEVER),
        left: moving.walls.map_or(-NEVER, |w| w[0]),
        right: moving.walls.map_or(NEVER, |w| w[1]),
    };
    if crowds {
        let passes = [CLEAR, KEY, SORT_RUN, RANGES, GATHER].map(|pipe| (pipe, false));
        let time = slot.and_then(|s| s.part(true, false));
        store.run(device, enc, &flock.now, settings, &passes, time);
    }
    let bumped = moving.floor.is_some() || moving.walls.is_some() || meets;
    let bench = store.bench.as_ref().filter(|_| crowds);
    let near = bench.map_or([&store.blank; 2], |b| [&b.lists[3], &b.lists[1]]);
    let bind = group(
        device,
        &store.fly_bgl,
        &[
            (0, &flock.now),
            (1, &flock.spare),
            (2, near[0]),
            (3, near[1]),
        ],
    );
    {
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("program-fly"),
            timestamp_writes: slot.and_then(|s| s.part(!crowds, !bumped)),
        });
        pass.set_pipeline(fly);
        pass.set_bind_group(0, frame, &[]);
        if let Some(letters) = letters {
            pass.set_bind_group(1, letters, &[]);
        }
        pass.set_bind_group(2, &bind, &[]);
        // Every place in the buffer, so what a shorter text left behind is cleared.
        let room = (flock.now.size() / KEPT_BYTES) as u32;
        pass.dispatch_workgroups(room.div_ceil(64), 1, 1);
    }
    std::mem::swap(&mut flock.now, &mut flock.spare);
    if !bumped {
        return;
    }
    let mut passes = Vec::new();
    if meets {
        passes.extend([CLEAR, BIGGEST, KEY, SORT_RUN, RANGES].map(|pipe| (pipe, false)));
    }
    let near = Settings {
        side: 0.0,
        keys: if meets { sorted } else { 0 },
        ..settings
    };
    if let Some(solid) = &moving.ink {
        store.run(device, enc, &flock.now, near, &passes, None);
        if let Some(bench) = &store.bench {
            let ink = store.ink.get_or_insert_with(|| InkStore::new(device));
            let time = slot.and_then(|s| s.part(false, true));
            ink.settle(device, enc, bench, (&flock.now, moving.count), solid, time);
        }
        return;
    }
    passes.push((BODIES, false));
    // An even number of rounds, so the last one writes where the first one read.
    let rounds = if meets { ROUNDS } else { FLOOR_ROUNDS };
    passes.extend((0..rounds).map(|round| (SOLVE, round % 2 == 1)));
    passes.extend([(SPEEDS, false), (DONE, false)]);
    let time = slot.and_then(|s| s.part(false, true));
    store.run(device, enc, &flock.now, near, &passes, time);
}
