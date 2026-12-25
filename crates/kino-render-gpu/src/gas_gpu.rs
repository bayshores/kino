//! A burst of hot gas, worked out step by step in a box of cells on the GPU. The same second of
//! the same seed always gives the same gas: a picture from earlier starts the burst again.

/// Cells along each side of the box.
pub const CELLS: u32 = 128;
/// Steps in a second of the burst.
const RATE: f32 = 60.0;
/// The first moments are the fastest: this many steps are cut in half.
const FINE_STEPS: u32 = 24;
/// Rounds of the pressure solve on each grid, and on the smallest.
const ROUNDS: usize = 10;
const LEAST_ROUNDS: usize = 30;
const LEAST: u32 = 16;
/// How far the fire's light spreads in the smoke, in cells of the light grid.
const SHINE_ROUNDS: usize = 14;
/// Steps sent to the GPU at once.
const BATCH: u32 = 12;

const ENTRIES: [&str; 14] = [
    "cs_still",
    "cs_start",
    "cs_carry_speed",
    "cs_carry_gas",
    "cs_mend_gas",
    "cs_turn",
    "cs_push",
    "cs_spread",
    "cs_half",
    "cs_guess",
    "cs_press",
    "cs_settle",
    "cs_light",
    "cs_shine",
];

type View = wgpu::TextureView;
type Pass = (usize, wgpu::BindGroup, u32);

pub struct Gas {
    pipes: Vec<wgpu::ComputePipeline>,
    settings: wgpu::Buffer,
    start: Vec<Pass>,
    /// One whole step, for even and odd steps.
    steps: [Vec<Pass>; 2],
    light: [Vec<Pass>; 2],
    gases: [View; 3],
    lit: View,
    /// The burst it holds: its seed, and how many steps it has made.
    now: Option<(u32, u32)>,
    /// The way to the light it was last lit from.
    sun: [f32; 4],
}

/// The gas between two steps.
pub struct Seen<'a> {
    pub gas: &'a View,
    pub before: &'a View,
    pub lit: &'a View,
    /// 0 is all `before`, 1 all `gas`.
    pub share: f32,
}

fn grid(device: &wgpu::Device, side: u32, format: wgpu::TextureFormat) -> View {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("gas"),
        size: wgpu::Extent3d {
            width: side,
            height: side,
            depth_or_array_layers: side,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D3,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    texture.create_view(&wgpu::TextureViewDescriptor::default())
}

impl Gas {
    pub fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gas"),
            source: wgpu::ShaderSource::Wgsl(include_str!("gas_passes.wgsl").into()),
        });
        let pipes: Vec<_> = ENTRIES
            .iter()
            .map(|entry| {
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(entry),
                    layout: None,
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    cache: None,
                })
            })
            .collect();
        let settings = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gas-settings"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let four = |side| grid(device, side, wgpu::TextureFormat::Rgba16Float);
        let one = |side| grid(device, side, wgpu::TextureFormat::R32Float);
        // 0: uses settings, 1: uses the sampler
        let pass = |name: &str, shared: &[u32], views: &[(u32, &View)], side: u32| -> Pass {
            let pipe = ENTRIES.iter().position(|e| *e == name).expect("a pass");
            let mut entries: Vec<_> = views
                .iter()
                .map(|(b, v)| wgpu::BindGroupEntry {
                    binding: *b,
                    resource: wgpu::BindingResource::TextureView(v),
                })
                .collect();
            if shared.contains(&0) {
                entries.push(wgpu::BindGroupEntry {
                    binding: 0,
                    resource: settings.as_entire_binding(),
                });
            }
            if shared.contains(&1) {
                entries.push(wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                });
            }
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(name),
                layout: &pipes[pipe].get_bind_group_layout(0),
                entries: &entries,
            });
            (pipe, bind, side.div_ceil(4))
        };
        let n = CELLS;
        let speeds = [four(n), four(n), four(n), four(n)];
        let gases = [four(n), four(n), four(n)];
        let turn = four(n);
        let mut sides = vec![n];
        while sides[sides.len() - 1] > LEAST {
            sides.push(sides[sides.len() - 1] / 2);
        }
        let spreads: Vec<_> = sides.iter().map(|s| one(*s)).collect();
        let pairs: Vec<_> = sides.iter().map(|s| [one(*s), one(*s)]).collect();
        let nothing = one(1);
        // Gas and speed 0 and 1 take turns; 2 is for work.
        let steps = [0, 1].map(|even: usize| {
            let (old, new) = (even, 1 - even);
            let mut all = vec![
                pass(
                    "cs_carry_gas",
                    &[0, 1],
                    &[(2, &speeds[old]), (3, &gases[old]), (5, &gases[2])],
                    n,
                ),
                pass(
                    "cs_mend_gas",
                    &[0, 1],
                    &[
                        (2, &speeds[old]),
                        (3, &gases[old]),
                        (4, &gases[2]),
                        (5, &gases[new]),
                    ],
                    n,
                ),
                pass(
                    "cs_carry_speed",
                    &[0, 1],
                    &[(2, &speeds[old]), (5, &speeds[2])],
                    n,
                ),
                pass("cs_turn", &[0, 1], &[(2, &speeds[2]), (5, &turn)], n),
                pass(
                    "cs_push",
                    &[0, 1],
                    &[
                        (2, &speeds[2]),
                        (3, &gases[new]),
                        (4, &turn),
                        (5, &speeds[3]),
                    ],
                    n,
                ),
                pass(
                    "cs_spread",
                    &[0],
                    &[(2, &speeds[3]), (3, &gases[new]), (8, &spreads[0])],
                    n,
                ),
            ];
            for level in 1..sides.len() {
                all.push(pass(
                    "cs_half",
                    &[],
                    &[(6, &spreads[level - 1]), (8, &spreads[level])],
                    sides[level],
                ));
            }
            let mut last = &nothing;
            for level in (0..sides.len()).rev() {
                let side = sides[level];
                all.push(pass(
                    "cs_guess",
                    &[],
                    &[(6, last), (8, &pairs[level][0])],
                    side,
                ));
                let rounds = if level + 1 == sides.len() {
                    LEAST_ROUNDS
                } else {
                    ROUNDS
                };
                for r in 0..rounds {
                    all.push(pass(
                        "cs_press",
                        &[],
                        &[
                            (6, &pairs[level][r % 2]),
                            (7, &spreads[level]),
                            (8, &pairs[level][(r + 1) % 2]),
                        ],
                        side,
                    ));
                }
                last = &pairs[level][rounds % 2];
            }
            all.push(pass(
                "cs_settle",
                &[0],
                &[(2, &speeds[3]), (6, last), (5, &speeds[new])],
                n,
            ));
            all
        });
        let half = n / 2;
        let lights = [four(half), four(half)];
        let light = [0, 1].map(|now: usize| {
            let mut all = vec![pass(
                "cs_light",
                &[0, 1],
                &[(3, &gases[now]), (5, &lights[0])],
                half,
            )];
            for r in 0..SHINE_ROUNDS {
                all.push(pass(
                    "cs_shine",
                    &[],
                    &[(4, &lights[r % 2]), (5, &lights[(r + 1) % 2])],
                    half,
                ));
            }
            all
        });
        let start = vec![
            pass("cs_still", &[0], &[(5, &speeds[0])], n),
            pass("cs_start", &[0], &[(5, &gases[0])], n),
        ];
        let [lit, _] = lights;
        Self {
            pipes,
            settings,
            start,
            steps,
            light,
            gases,
            lit,
            now: None,
            sun: [0.0; 4],
        }
    }

    /// The gas `seconds` after the start: what it is made of, and what lights it. The last steps go
    /// into `enc`, so that a picture already in it keeps the gas it was drawn with.
    pub fn at(
        &mut self,
        (device, queue): (&wgpu::Device, &wgpu::Queue),
        enc: &mut wgpu::CommandEncoder,
        (seed, sun): (u32, [f32; 4]),
        seconds: f32,
    ) -> Seen<'_> {
        let steps = seconds.max(0.0) * RATE;
        let fine = FINE_STEPS as f32;
        let made = (steps * 2.0).min(fine) + (steps - fine / 2.0).max(0.0);
        let want = made.ceil() as u32;
        let at = match self.now {
            Some((held, at)) if held == seed && at <= want => at,
            _ => {
                // From the start. A long way goes in parts, so that none holds up the GPU.
                let mut own = device.create_command_encoder(&Default::default());
                let mut at = 0;
                self.tell(
                    device,
                    if want > BATCH { &mut own } else { enc },
                    0,
                    seed,
                    sun,
                );
                self.run(if want > BATCH { &mut own } else { enc }, &self.start);
                while at + BATCH < want {
                    for step in at..at + BATCH {
                        self.step(device, &mut own, step, seed, sun);
                    }
                    at += BATCH;
                    let next = device.create_command_encoder(&Default::default());
                    queue.submit(Some(std::mem::replace(&mut own, next).finish()));
                }
                at
            }
        };
        for step in at..want {
            self.step(device, enc, step, seed, sun);
        }
        let held = (want % 2) as usize;
        if self.now != Some((seed, want)) || self.sun != sun {
            self.tell(device, enc, want, seed, sun);
            self.run(enc, &self.light[held]);
        }
        (self.now, self.sun) = (Some((seed, want)), sun);
        Seen {
            gas: &self.gases[held],
            before: &self.gases[1 - held],
            lit: &self.lit,
            share: if want == 0 {
                1.0
            } else {
                1.0 - (want as f32 - made)
            },
        }
    }

    fn step(
        &self,
        device: &wgpu::Device,
        enc: &mut wgpu::CommandEncoder,
        step: u32,
        seed: u32,
        sun: [f32; 4],
    ) {
        self.tell(device, enc, step, seed, sun);
        self.run(enc, &self.steps[(step % 2) as usize]);
    }

    /// Settings for the passes that follow in `enc`; many steps share one submit.
    fn tell(
        &self,
        device: &wgpu::Device,
        enc: &mut wgpu::CommandEncoder,
        step: u32,
        seed: u32,
        sun: [f32; 4],
    ) {
        use wgpu::util::DeviceExt;
        let (dt, now) = if step < FINE_STEPS {
            (0.5 / RATE, step as f32 * 0.5 / RATE)
        } else {
            (1.0 / RATE, (step - FINE_STEPS / 2) as f32 / RATE)
        };
        let all = [[dt, now, seed as f32, CELLS as f32], sun];
        let from = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&all),
            usage: wgpu::BufferUsages::COPY_SRC,
        });
        enc.copy_buffer_to_buffer(&from, 0, &self.settings, 0, 32);
    }

    fn run(&self, enc: &mut wgpu::CommandEncoder, passes: &[Pass]) {
        let mut pass = enc.begin_compute_pass(&Default::default());
        for (pipe, bind, groups) in passes {
            pass.set_pipeline(&self.pipes[*pipe]);
            pass.set_bind_group(0, bind, &[]);
            pass.dispatch_workgroups(*groups, *groups, *groups);
        }
    }
}

/// Bursts worked out at the same time, each for its own effect of a layer. The one not asked for
/// the longest makes room.
#[derive(Default)]
pub(crate) struct Gases(Vec<(String, Gas)>);

impl Gases {
    const MOST: usize = 3;

    pub(crate) fn of(&mut self, device: &wgpu::Device, whose: &str) -> &mut Gas {
        let mine = match self.0.iter().position(|(name, _)| name == whose) {
            Some(i) => self.0.remove(i),
            None if self.0.len() < Self::MOST => (whose.to_string(), Gas::new(device)),
            None => {
                let mut oldest = self.0.remove(0);
                oldest.0 = whose.to_string();
                oldest.1.now = None;
                oldest
            }
        };
        self.0.push(mine);
        &mut self.0.last_mut().expect("just added").1
    }
}
