//! Turns a program's code into its pipelines. The driver takes 50 to 200 ms for each one it has
//! not seen, so the pipelines of one program are made side by side.

use kino_program::Program;

use super::{DEPTH_FORMAT, ReadyProgram, SAMPLES, STATE_FORMAT, stage, world};
use crate::RenderError;
use crate::gpu_context::block_on_simple;

/// What one pipeline of a program is for.
#[derive(Clone, Copy)]
struct Part {
    entries: [&'static str; 2],
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
    /// `None` for a full-frame pass, or whether a 3D pass writes depth.
    solid: Option<bool>,
    /// Whether it reads where letters and dots are.
    moves: bool,
}

fn full(entry: &'static str, format: wgpu::TextureFormat) -> Part {
    Part {
        entries: ["vs_full", entry],
        format,
        blend: None,
        solid: None,
        moves: false,
    }
}

/// What the passes of a program can read. In a pair the second is for programs that move letters.
#[derive(Clone, Copy)]
pub(super) struct Layouts<'a> {
    /// The pictures, the letters, the dots that remember, and the light.
    pub groups: [&'a wgpu::BindGroupLayout; 4],
    pub full: &'a wgpu::PipelineLayout,
    pub letters: &'a wgpu::PipelineLayout,
    /// For drawing dots that remember.
    pub dots: &'a [wgpu::PipelineLayout; 2],
    pub fly: &'a [wgpu::PipelineLayout; 2],
    pub world: &'a wgpu::PipelineLayout,
}

pub(super) fn build(
    device: &wgpu::Device,
    layouts: Layouts<'_>,
    code: &str,
    format: wgpu::TextureFormat,
) -> Result<ReadyProgram, RenderError> {
    let program = kino_program::compile(code)
        .map_err(|e| RenderError::Render(format!("GPU program: {e}")))?;
    let (module, problem) = checked(device, || {
        device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("kino-program"),
            source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(program.module.clone())),
        })
    });
    let first_problem = std::sync::Mutex::new(problem);
    let letters = program.header.units.is_some();
    let drawn = match (program.has_fly, letters) {
        (true, letters) => &layouts.dots[usize::from(letters)],
        (false, true) => layouts.letters,
        (false, false) => layouts.full,
    };
    let note = |problem: Option<String>| {
        if let (Some(problem), Ok(mut first)) = (problem, first_problem.lock()) {
            first.get_or_insert(problem);
        }
    };
    let make = |part: Option<Part>| {
        let part = part?;
        let layout = if part.moves { drawn } else { layouts.full };
        let (pipe, problem) = checked(device, || pipeline(device, &module, layout, part));
        note(problem);
        Some(pipe)
    };
    let fly = || {
        let layout = &layouts.fly[usize::from(letters)];
        let made = || fly_pipeline(device, &module, layout);
        let (pipe, problem) = program.has_fly.then(|| checked(device, made))?;
        note(problem);
        Some(pipe)
    };
    let parts = Parts::of(&program, format);
    let lit = || {
        let made = || stage::pipes(device, &module, &program, layouts.groups, format);
        let (pipes, problem) =
            (program.header.light.any() && !program.header.world).then(|| checked(device, made))?;
        note(problem);
        Some(pipes)
    };
    let place_in = || {
        let made = || world::pipes(device, &module, layouts.world, format);
        let (pipes, problem) = (program.header.world).then(|| checked(device, made))?;
        note(problem);
        Some(pipes)
    };
    let (((paint, fly), (step, step2)), ((force, (place, world)), (solid, (clear, stage)))) =
        rayon::join(
            || {
                rayon::join(
                    || rayon::join(|| make(parts.paint), fly),
                    || rayon::join(|| make(parts.step), || make(parts.step2)),
                )
            },
            || {
                rayon::join(
                    || {
                        rayon::join(
                            || make(parts.force),
                            || rayon::join(|| make(parts.place), place_in),
                        )
                    },
                    || {
                        rayon::join(
                            || make(parts.solid),
                            || rayon::join(|| make(parts.clear), lit),
                        )
                    },
                )
            },
        );
    if let Some(problem) = first_problem.into_inner().unwrap_or_default() {
        return Err(RenderError::Render(format!("GPU program: {problem}")));
    }
    Ok(ReadyProgram {
        program,
        paint,
        step,
        step2,
        force,
        solid,
        clear,
        place,
        fly,
        stage,
        world,
    })
}

/// Runs `make` and answers what the GPU refused in it. Scopes belong to one thread each.
fn checked<T>(device: &wgpu::Device, make: impl FnOnce() -> T) -> (T, Option<String>) {
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let made = make();
    let problem = block_on_simple(scope.pop());
    (made, problem.map(|p| p.to_string()))
}

#[derive(Default)]
struct Parts {
    paint: Option<Part>,
    step: Option<Part>,
    step2: Option<Part>,
    force: Option<Part>,
    solid: Option<Part>,
    clear: Option<Part>,
    place: Option<Part>,
}

impl Parts {
    fn of(program: &Program, format: wgpu::TextureFormat) -> Self {
        let mut parts = Self {
            step: (program.has_step).then(|| full("fs_step", STATE_FORMAT)),
            step2: (program.has_step2).then(|| full("fs_step2", STATE_FORMAT)),
            force: (program.has_force).then(|| full("fs_step_force", STATE_FORMAT)),
            ..Self::default()
        };
        if program.header.world {
            return parts;
        }
        let [vertex, solid, clear] = if program.has_scatter {
            ["vs_dots", "fs_dots_solid", "fs_dots_clear"]
        } else if program.has_bend {
            ["vs_mesh", "fs_mesh_solid", "fs_mesh_clear"]
        } else {
            parts.paint = Some(full("fs_paint", format));
            return parts;
        };
        parts.place = (program.header.units.is_some()).then(|| Part {
            moves: true,
            ..full("fs_place", wgpu::TextureFormat::Rgba32Float)
        });
        // The passes of stage.rs draw it then.
        if program.header.light.any() {
            return parts;
        }
        let add = program.header.add;
        parts.solid = (!add).then_some(Part {
            entries: [vertex, solid],
            format,
            blend: None,
            solid: Some(true),
            moves: true,
        });
        parts.clear = Some(Part {
            entries: [vertex, clear],
            format,
            blend: Some(see_through(add)),
            solid: Some(false),
            moves: true,
        });
        parts
    }
}

/// How see-through things go over what is behind them; with `blend add` their light adds up.
pub(super) fn see_through(add: bool) -> wgpu::BlendState {
    let over = wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING;
    if !add {
        return over;
    }
    wgpu::BlendState {
        color: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        },
        alpha: over.alpha,
    }
}

fn pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    part: Part,
) -> wgpu::RenderPipeline {
    let [vertex, fragment] = part.entries;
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
        depth_stencil: part.solid.map(|writes| wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(writes),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: wgpu::MultisampleState {
            count: if part.solid.is_some() { SAMPLES } else { 1 },
            ..Default::default()
        },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(fragment),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: part.format,
                blend: part.blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn fly_pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
) -> wgpu::ComputePipeline {
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("cs_fly"),
        layout: Some(layout),
        module,
        entry_point: Some("cs_fly"),
        compilation_options: Default::default(),
        cache: None,
    })
}
