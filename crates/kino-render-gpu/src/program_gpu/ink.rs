//! Solid letters: runs the passes of `ink_passes.wgsl`, which push letters apart by the circles that
//! cover their ink, and off the solid part of another layer (`//! solid on rock`).
//!
//! The neighbor search before it is the one all dots use (dots.rs).

use bytemuck::{Pod, Zeroable};
use wgpu::util::{BufferInitDescriptor, DeviceExt};

use super::dots::{Bench, list};
use super::{STATE_FORMAT, Warp, make_texture};

/// Bytes of one `Letter` in the shader.
const LETTER_BYTES: u64 = 96;
/// Rounds in which touching letters push each other apart; even, so the last one writes where the
/// first one read.
const ROUNDS: usize = 16;

const ENTRIES: [(&str, &[u32]); 4] = [
    ("cs_letters", &[0, 2, 8, 11, 12]),
    ("cs_letters_solve", &[0, 3, 4, 5, 8, 9, 11, 12, 13, 14, 15]),
    ("cs_letters_speeds", &[0, 8, 10, 11]),
    (
        "cs_letters_done",
        &[0, 2, 3, 4, 5, 8, 10, 11, 12, 13, 14, 15],
    ),
];

/// What letters land on, as it is at one step of a tick.
#[derive(Clone)]
pub(crate) struct Rock {
    /// Its distance field on the canvas, in scene units.
    pub field: wgpu::TextureView,
    /// From the uv of the letters' layer to the canvas, and to where that spot of the rock was one
    /// tick before; nothing when it has not moved.
    pub to_canvas: Warp,
    pub was: Option<Warp>,
    pub layer: [f32; 2],
    pub scene: [f32; 2],
    /// How much of the tick is still to come after this step, and a step's share of it.
    pub to_come: f32,
    pub step: f32,
}

/// The circles of every letter (`Cover::numbers`), and what they land on.
#[derive(Clone)]
pub(crate) struct Solid {
    pub covers: wgpu::Buffer,
    pub rock: Option<Rock>,
}

/// Mirrors `Rock` in ink_passes.wgsl.
#[repr(C)]
#[derive(Debug, Copy, Clone, Pod, Zeroable)]
struct RockNumbers {
    to_canvas: Warp,
    was: Warp,
    size: [f32; 4],
    now: [f32; 4],
}

pub(super) struct InkStore {
    pipes: Vec<wgpu::ComputePipeline>,
    sampler: wgpu::Sampler,
    blank: wgpu::TextureView,
    /// Room for the letters, as many as the last bench had.
    letters: Option<(u32, wgpu::Buffer)>,
}

impl InkStore {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let source = concat!(
            include_str!("dots_passes.wgsl"),
            "\n",
            include_str!("ink_passes.wgsl")
        );
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("program-ink"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let pipes = ENTRIES.map(|(entry, _)| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        });
        Self {
            pipes: pipes.into(),
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("program-ink-sampler"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            blank: make_texture(device, "program-ink-blank", [1; 3], 1, 1, STATE_FORMAT)
                .create_view(&wgpu::TextureViewDescriptor::default()),
            letters: None,
        }
    }

    /// Keeps the `count` letters of `kept` apart after the search has filled `bench`.
    pub(super) fn settle(
        &mut self,
        device: &wgpu::Device,
        enc: &mut wgpu::CommandEncoder,
        bench: &Bench,
        (kept, count): (&wgpu::Buffer, u32),
        solid: &Solid,
        time: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        if self.letters.as_ref().is_none_or(|l| l.0 != bench.room) {
            let bytes = u64::from(bench.room) * LETTER_BYTES;
            self.letters = Some((bench.room, list(device, bytes)));
        }
        let Some((_, letters)) = &self.letters else {
            return;
        };
        let mut numbers = RockNumbers::zeroed();
        if let Some(rock) = &solid.rock {
            let field = rock.field.texture();
            let moves = f32::from(u8::from(rock.was.is_some()));
            numbers = RockNumbers {
                to_canvas: rock.to_canvas,
                was: rock.was.unwrap_or_default(),
                size: [rock.layer[0], rock.layer[1], rock.scene[0], rock.scene[1]],
                now: [
                    1.0,
                    rock.to_come * moves,
                    rock.step * moves,
                    rock.scene[0] / field.width() as f32,
                ],
            };
        }
        let numbers = device.create_buffer_init(&BufferInitDescriptor {
            label: Some("program-rock"),
            contents: bytemuck::bytes_of(&numbers),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let field = solid.rock.as_ref().map_or(&self.blank, |rock| &rock.field);
        let bind = |pass: usize, flip: bool| {
            let entries: Vec<_> = ENTRIES[pass]
                .1
                .iter()
                .map(|&binding| wgpu::BindGroupEntry {
                    binding,
                    resource: match binding {
                        0 => bench.settings.as_entire_binding(),
                        2 => kept.as_entire_binding(),
                        8 if flip => bench.lists[6].as_entire_binding(),
                        9 if flip => bench.lists[5].as_entire_binding(),
                        11 => letters.as_entire_binding(),
                        12 => solid.covers.as_entire_binding(),
                        13 => numbers.as_entire_binding(),
                        14 => wgpu::BindingResource::TextureView(field),
                        15 => wgpu::BindingResource::Sampler(&self.sampler),
                        n => bench.lists[n as usize - 3].as_entire_binding(),
                    },
                })
                .collect();
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("program-ink-bg"),
                layout: &self.pipes[pass].get_bind_group_layout(0),
                entries: &entries,
            })
        };
        let solve = [bind(1, false), bind(1, true)];
        let mut order = vec![(0, bind(0, false))];
        order.extend((0..ROUNDS).map(|round| (1, solve[round % 2].clone())));
        order.extend([(2, bind(2, false)), (3, bind(3, false))]);
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("program-ink"),
            timestamp_writes: time,
        });
        for (pipe, bind) in &order {
            pass.set_pipeline(&self.pipes[*pipe]);
            pass.set_bind_group(0, bind, &[]);
            pass.dispatch_workgroups(count.div_ceil(64), 1, 1);
        }
    }
}
