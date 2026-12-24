//! Times each program's own passes on the GPU, and notices the ones that never finished.
//!
//! A pass that hangs is stopped by the driver, which tells nobody: the frame simply comes back
//! blank. Each pass therefore writes the time it began and the time it ended. One that did not end
//! after it began in this frame was stopped.

use crate::RenderError;

/// Passes timed between two looks at the clock. A frame with more is looked at in parts.
const MOST_PASSES: u32 = 1_024;
/// Steps are looked at when this many are waiting, or when some took longer than this.
const MANY_PASSES: usize = 768;
const LONG_WAIT_MS: f64 = 50.0;

/// What one program cost on the GPU in the frame drawn last. What it asks kino to draw for it
/// (other layers, earlier frames, motion) is not in it.
#[derive(Debug, Clone, PartialEq)]
pub struct ProgramTime {
    pub layer: String,
    pub effect: String,
    /// Steps the state moved, and what all of them took.
    pub steps: u32,
    pub step_ms: f64,
    pub draw_ms: f64,
}

/// The two places a pass writes its times to.
pub(crate) struct Slot {
    set: wgpu::QuerySet,
    first: u32,
}

impl Slot {
    pub fn writes(&self) -> wgpu::RenderPassTimestampWrites<'_> {
        wgpu::RenderPassTimestampWrites {
            query_set: &self.set,
            beginning_of_pass_write_index: Some(self.first),
            end_of_pass_write_index: Some(self.first + 1),
        }
    }

    /// For work of several passes in a row: only the first writes the start, only the last the end.
    pub fn part(&self, first: bool, last: bool) -> Option<wgpu::ComputePassTimestampWrites<'_>> {
        (first || last).then(|| wgpu::ComputePassTimestampWrites {
            query_set: &self.set,
            beginning_of_pass_write_index: first.then_some(self.first),
            end_of_pass_write_index: last.then_some(self.first + 1),
        })
    }
}

struct Clock {
    set: wgpu::QuerySet,
    resolved: wgpu::Buffer,
    read: wgpu::Buffer,
}

impl Clock {
    fn new(device: &wgpu::Device) -> Self {
        let count = MOST_PASSES * 2;
        let buffer = |label, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: u64::from(count) * 8,
                usage: usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        Self {
            set: device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("program-times"),
                ty: wgpu::QueryType::Timestamp,
                count,
            }),
            resolved: buffer(
                "program-times",
                wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            ),
            read: buffer("program-times-read", wgpu::BufferUsages::MAP_READ),
        }
    }

    /// The first `count` times, once every pass sent so far is over.
    fn read(&self, device: &wgpu::Device, queue: &wgpu::Queue, count: u32) -> Option<Vec<u64>> {
        // A pass writes its end after the passes that do not read its picture may have begun.
        device.poll(wgpu::PollType::wait_indefinitely()).ok()?;
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("program-times"),
        });
        enc.resolve_query_set(&self.set, 0..count, &self.resolved, 0);
        let bytes = u64::from(count) * 8;
        enc.copy_buffer_to_buffer(&self.resolved, 0, &self.read, 0, bytes);
        queue.submit(Some(enc.finish()));
        let slice = self.read.slice(..bytes);
        slice.map_async(wgpu::MapMode::Read, |_| ());
        device.poll(wgpu::PollType::wait_indefinitely()).ok()?;
        let times = bytemuck::pod_collect_to_vec(&slice.get_mapped_range().ok()?[..]);
        self.read.unmap();
        Some(times)
    }
}

pub(crate) struct Watch {
    /// `None` where the GPU cannot tell the time.
    clock: Option<Clock>,
    /// Which of `times` each timed pass belongs to, and whether it is a step.
    passes: Vec<(usize, bool)>,
    names: Vec<String>,
    times: Vec<ProgramTime>,
    /// The newest time ever read: an older one is left from an earlier frame.
    latest: u64,
    stopped: bool,
}

impl Watch {
    pub fn new(device: &wgpu::Device) -> Self {
        let can = device.features().contains(wgpu::Features::TIMESTAMP_QUERY);
        Self {
            clock: can.then(|| Clock::new(device)),
            passes: Vec::new(),
            names: Vec::new(),
            times: Vec::new(),
            latest: 0,
            stopped: false,
        }
    }

    pub fn start_frame(&mut self) {
        self.passes.clear();
        self.names.clear();
        self.times.clear();
        self.stopped = false;
    }

    pub fn times(&self) -> &[ProgramTime] {
        &self.times
    }

    /// Whether a pass was stopped in this frame.
    pub fn stopped(&self) -> bool {
        self.stopped
    }

    /// Where the next pass of this program writes its times.
    pub fn slot(&mut self, (layer, name): (&str, &str), effect: &str, step: bool) -> Option<Slot> {
        let set = self.clock.as_ref()?.set.clone();
        let first = self.passes.len() as u32 * 2;
        if first >= MOST_PASSES * 2 {
            return None;
        }
        let known = |t: &ProgramTime| t.effect == effect && t.layer == layer;
        let at = self.times.iter().position(known).unwrap_or_else(|| {
            self.names.push(name.to_string());
            self.times.push(ProgramTime {
                layer: layer.to_string(),
                effect: effect.to_string(),
                steps: 0,
                step_ms: 0.0,
                draw_ms: 0.0,
            });
            self.times.len() - 1
        });
        self.passes.push((at, step));
        Some(Slot { set, first })
    }

    /// Whether a long run of steps should stop for a look. `waited`: how long the last ones took.
    pub fn is_due(&self, waited: std::time::Duration) -> bool {
        let long = waited.as_secs_f64() * 1000.0 > LONG_WAIT_MS;
        !self.passes.is_empty() && (long || self.passes.len() >= MANY_PASSES)
    }

    pub fn count_step(&mut self) {
        if let Some((at, true)) = self.passes.last() {
            self.times[*at].steps += 1;
        }
    }

    /// Adds up the passes sent so far. The first one that was stopped is an error that names its
    /// program: the ones after it are stopped with it.
    pub fn look(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> Result<(), RenderError> {
        let passes = std::mem::take(&mut self.passes);
        let Some(clock) = self.clock.as_ref().filter(|_| !passes.is_empty()) else {
            return Ok(());
        };
        let count = passes.len() as u32 * 2;
        let read = clock.read(device, queue, count);
        let read = read.ok_or_else(|| {
            RenderError::Render("the GPU did not tell how long programs took".to_string())
        })?;
        let to_ms = f64::from(queue.get_timestamp_period()) / 1e6;
        // Passes overlap, so each one counts from where the ones before it ended.
        let (before, mut over) = (self.latest, self.latest);
        for ((at, step), [begin, end]) in passes.into_iter().zip(read.as_chunks::<2>().0) {
            if *begin <= before || end < begin {
                self.stopped = true;
                let time = &self.times[at];
                return Err(RenderError::Program {
                    layer: time.layer.clone(),
                    name: self.names[at].clone(),
                    effect: time.effect.clone(),
                    message: format!(
                        "it is too heavy: the GPU stopped it before its {} was done. Use fewer loop turns, noise calls, dots or copies",
                        if step { "step" } else { "picture" }
                    ),
                });
            }
            let ms = end.saturating_sub(over.max(*begin)) as f64 * to_ms;
            over = over.max(*end);
            let time = &mut self.times[at];
            *(if step {
                &mut time.step_ms
            } else {
                &mut time.draw_ms
            }) += ms;
        }
        self.latest = over;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu_context::{GpuContext, RenderTarget};

    const FILL: &str = "
        @vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
            return vec4f(f32(i % 2u) * 4.0 - 1.0, f32(i / 2u) * 4.0 - 1.0, 0.0, 1.0);
        }
        @fragment fn fs() -> @location(0) vec4f { return vec4f(1.0); }";

    /// Sends one pass that fills a picture, or only takes its place. It has to draw: some GPUs
    /// write no end for a pass that only clears.
    fn pass(ctx: &GpuContext, watch: &mut Watch, effect: &str, runs: bool) {
        let slot = watch.slot(("layer", "Card"), effect, false);
        if !runs {
            return;
        }
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let to = RenderTarget::new(&ctx.device, 64, 64, format, "test");
        let mut enc = ctx.device.create_command_encoder(&Default::default());
        let module = ctx
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: None,
                source: wgpu::ShaderSource::Wgsl(FILL.into()),
            });
        let pipe = (ctx.device).create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(format.into())],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let mut drawn = super::super::color_pass(&mut enc, &to.view, slot.as_ref());
        drawn.set_pipeline(&pipe);
        drawn.draw(0..3, 0..1);
        drop(drawn);
        ctx.queue.submit(Some(enc.finish()));
    }

    #[test]
    fn a_pass_that_never_ends_names_its_program_and_the_next_frame_is_fine() {
        let ctx = GpuContext::new().expect("a GPU");
        let mut watch = Watch::new(&ctx.device);
        if watch.clock.is_none() {
            return; // a virtual machine's GPU: it cannot tell the time, so nothing is watched
        }
        // The second frame finds the times of the first one in the same places.
        for stops in [false, true, false] {
            watch.start_frame();
            pass(&ctx, &mut watch, "one", true);
            pass(&ctx, &mut watch, "two", !stops);
            pass(&ctx, &mut watch, "three", !stops);
            let looked = watch.look(&ctx.device, &ctx.queue);
            assert_eq!(watch.stopped(), stops);
            match looked {
                Err(RenderError::Program { effect, name, .. }) => {
                    assert!(stops);
                    assert_eq!((effect.as_str(), name.as_str()), ("two", "Card"));
                }
                other => assert!(other.is_ok() && !stops, "{other:?}"),
            }
        }
        assert_eq!(watch.times().len(), 3);
    }
}
