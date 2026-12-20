//! Low-level `wgpu 31` device, compiled render pipelines, reusable offscreen render targets,
//! and aligned readback staging buffers for `kino-render-gpu`.

use bytemuck::{Pod, Zeroable};

use crate::RenderError;

const SHADERS_WGSL: &str = include_str!("shaders.wgsl");

#[repr(C)]
#[derive(Debug, Copy, Clone, Pod, Zeroable)]
pub struct BgUniforms {
    pub color0: [f32; 4],
    pub color1: [f32; 4],
    pub color2: [f32; 4],
    pub grad: [f32; 4],
    pub viewport: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Copy, Clone, Pod, Zeroable)]
pub struct LayerUniforms {
    pub mvp: [[f32; 4]; 4],
    pub params0: [f32; 4],
    pub params1: [f32; 4],
    pub clip_rect: [f32; 4],
    pub clip_params: [f32; 4],
    pub reveal_geom: [f32; 4],
    pub reveal_edge_color: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Copy, Clone, Pod, Zeroable)]
pub struct BlurUniforms {
    pub params: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Copy, Clone, Pod, Zeroable)]
pub struct GlassUniforms {
    pub p0: [f32; 4],
    pub p1: [f32; 4],
    pub bounds: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Copy, Clone, Pod, Zeroable)]
pub struct MaskUniforms {
    pub params: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Copy, Clone, Pod, Zeroable)]
pub struct FinishUniforms {
    pub f0: [f32; 4],
    pub f1: [f32; 4],
    pub viewport: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Copy, Clone, Pod, Zeroable)]
pub struct AccumUniforms {
    pub params: [f32; 4],
}

/// Reusable 2D RGBA8 offscreen render target.
pub struct RenderTarget {
    pub width: u32,
    pub height: u32,
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
}

impl RenderTarget {
    pub fn new(
        device: &wgpu::Device,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
        label: &str,
    ) -> Self {
        let w = width.max(1);
        let h = height.max(1);
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Self {
            width: w,
            height: h,
            texture,
            view,
        }
    }
}

/// Reusable CPU-readable staging buffer for fast GPU-to-CPU frame downloads.
pub struct StagingReadback {
    pub width: u32,
    pub height: u32,
    pub padded_bpr: u32,
    pub buffer: wgpu::Buffer,
}

impl StagingReadback {
    pub fn new(device: &wgpu::Device, width: u32, height: u32) -> Self {
        let w = width.max(1);
        let h = height.max(1);
        let unpadded = w * 4;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_bpr = unpadded.div_ceil(align) * align;
        let size = u64::from(padded_bpr) * u64::from(h);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("kino-readback-staging"),
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Self {
            width: w,
            height: h,
            padded_bpr,
            buffer,
        }
    }
}

/// Holds the initialized `wgpu 31` device, queue, samplers, bind group layouts, and render
/// pipelines shared by `GpuCompositor`.
pub struct GpuContext {
    pub adapter_name: String,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub linear_sampler: wgpu::Sampler,

    pub bg_bgl: wgpu::BindGroupLayout,
    pub bg_pipeline: wgpu::RenderPipeline,

    pub layer_bgl: wgpu::BindGroupLayout,
    pub layer_normal_pipeline: wgpu::RenderPipeline,
    pub layer_add_pipeline: wgpu::RenderPipeline,
    pub layer_blend_pipeline: wgpu::RenderPipeline,

    pub blur_bgl: wgpu::BindGroupLayout,
    pub blur_pipeline: wgpu::RenderPipeline,

    pub glass_bgl: wgpu::BindGroupLayout,
    pub glass_pipeline: wgpu::RenderPipeline,

    pub mask_bgl: wgpu::BindGroupLayout,
    pub mask_pipeline: wgpu::RenderPipeline,

    pub effect_bgl: wgpu::BindGroupLayout,
    pub effect_pipeline: wgpu::RenderPipeline,

    pub finish_bgl: wgpu::BindGroupLayout,
    pub finish_pipeline: wgpu::RenderPipeline,

    pub accum_bgl: wgpu::BindGroupLayout,
    pub accum_pipeline: wgpu::RenderPipeline,
    pub accum_resolve_pipeline: wgpu::RenderPipeline,

    pub dummy_2d: RenderTarget,
}

impl GpuContext {
    /// Initializes a hardware GPU context (preferring Metal on macOS).
    pub fn new() -> Result<Self, RenderError> {
        let backends = if cfg!(target_os = "macos") {
            wgpu::Backends::METAL
        } else {
            wgpu::Backends::PRIMARY
        };
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });

        let adapter = block_on_simple(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .map_err(|e| RenderError::Render(format!("failed to acquire wgpu adapter: {e}")))?;

        let adapter_name = adapter.get_info().name.clone();
        let (device, queue) = block_on_simple(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("kino-render-gpu-device"),
            ..Default::default()
        }))
        .map_err(|e| RenderError::Render(format!("failed to create wgpu device: {e}")))?;

        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("kino-compositor-wgsl"),
            source: wgpu::ShaderSource::Wgsl(SHADERS_WGSL.into()),
        });
        if let Some(err) = block_on_simple(scope.pop()) {
            let info = block_on_simple(shader.get_compilation_info());
            let details: Vec<String> = info
                .messages
                .iter()
                .map(|m| {
                    if let Some(loc) = m.location {
                        format!(
                            "line {} col {}: {}",
                            loc.line_number, loc.line_position, m.message
                        )
                    } else {
                        m.message.clone()
                    }
                })
                .collect();
            return Err(RenderError::Render(format!(
                "WGSL compile error: {err}; details: {}",
                details.join(" | ")
            )));
        }

        let linear_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("kino-linear-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });

        // 1. Background
        let bg_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bg-bgl"),
            entries: &[uniform_entry(0, wgpu::ShaderStages::FRAGMENT)],
        });
        let bg_pipeline = create_pipe(
            &device,
            "bg-pipe",
            &[&bg_bgl],
            &shader,
            "vs_fullscreen",
            "fs_bg",
            wgpu::TextureFormat::Rgba8Unorm,
            None,
        );

        // 2. Layer quad (normal hardware alpha, additive hardware blend, programmable blend)
        let layer_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("layer-bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT),
                tex2d_entry(1),
                tex2d_entry(2),
                sampler_entry(3),
            ],
        });
        let layer_normal_pipeline = create_pipe(
            &device,
            "layer-normal-pipe",
            &[&layer_bgl],
            &shader,
            "vs_layer_quad",
            "fs_layer_normal",
            wgpu::TextureFormat::Rgba8Unorm,
            Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
        );
        let add_blend = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
        };
        let layer_add_pipeline = create_pipe(
            &device,
            "layer-add-pipe",
            &[&layer_bgl],
            &shader,
            "vs_layer_quad",
            "fs_layer_normal",
            wgpu::TextureFormat::Rgba8Unorm,
            Some(add_blend),
        );
        let layer_blend_pipeline = create_pipe(
            &device,
            "layer-blend-pipe",
            &[&layer_bgl],
            &shader,
            "vs_layer_quad",
            "fs_layer_blend",
            wgpu::TextureFormat::Rgba8Unorm,
            None,
        );

        // 3. Separable Gaussian Blur
        let blur_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blur-bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::FRAGMENT),
                tex2d_entry(1),
                sampler_entry(2),
            ],
        });
        let blur_pipeline = create_pipe(
            &device,
            "blur-pipe",
            &[&blur_bgl],
            &shader,
            "vs_fullscreen",
            "fs_blur",
            wgpu::TextureFormat::Rgba8Unorm,
            None,
        );

        // 4. Liquid Glass
        let glass_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("glass-bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::FRAGMENT),
                tex2d_entry(1),
                tex2d_entry(2),
                sampler_entry(3),
            ],
        });
        let glass_pipeline = create_pipe(
            &device,
            "glass-pipe",
            &[&glass_bgl],
            &shader,
            "vs_fullscreen",
            "fs_glass",
            wgpu::TextureFormat::Rgba8Unorm,
            None,
        );

        // 5. Mask compositing
        let mask_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mask-bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::FRAGMENT),
                tex2d_entry(1),
                tex2d_entry(2),
                sampler_entry(3),
            ],
        });
        let mask_pipeline = create_pipe(
            &device,
            "mask-pipe",
            &[&mask_bgl],
            &shader,
            "vs_fullscreen",
            "fs_mask",
            wgpu::TextureFormat::Rgba8Unorm,
            None,
        );

        // 6. Unified Effect Uber-Shader
        let effect_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("effect-bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::FRAGMENT),
                tex2d_entry(1),
                tex2d_entry(2),
                tex3d_entry(3),
                sampler_entry(4),
            ],
        });
        let effect_pipeline = create_pipe(
            &device,
            "effect-uber-pipe",
            &[&effect_bgl],
            &shader,
            "vs_fullscreen",
            "fs_effect_uber",
            wgpu::TextureFormat::Rgba8Unorm,
            None,
        );

        // 7. Scene Finish + Letterbox + Dithering
        let finish_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("finish-bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::FRAGMENT),
                tex2d_entry(1),
                tex2d_entry(2),
                sampler_entry(3),
            ],
        });
        let finish_pipeline = create_pipe(
            &device,
            "finish-pipe",
            &[&finish_bgl],
            &shader,
            "vs_fullscreen",
            "fs_finish",
            wgpu::TextureFormat::Rgba8Unorm,
            None,
        );

        // 8. Multi-sample shutter accumulation (additive blend into Rgba16Float or Rgba8Unorm)
        let accum_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("accum-bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::FRAGMENT),
                tex2d_entry(1),
                sampler_entry(2),
            ],
        });
        let accum_blend = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        };
        let accum_pipeline = create_pipe(
            &device,
            "accum-pipe",
            &[&accum_bgl],
            &shader,
            "vs_fullscreen",
            "fs_accum",
            wgpu::TextureFormat::Rgba16Float,
            Some(accum_blend),
        );
        let accum_resolve_pipeline = create_pipe(
            &device,
            "accum-resolve-pipe",
            &[&accum_bgl],
            &shader,
            "vs_fullscreen",
            "fs_accum_resolve",
            wgpu::TextureFormat::Rgba8Unorm,
            None,
        );

        let dummy_2d = RenderTarget::new(&device, 1, 1, wgpu::TextureFormat::Rgba8Unorm, "dummy");

        Ok(Self {
            adapter_name,
            device,
            queue,
            linear_sampler,
            bg_bgl,
            bg_pipeline,
            layer_bgl,
            layer_normal_pipeline,
            layer_add_pipeline,
            layer_blend_pipeline,
            blur_bgl,
            blur_pipeline,
            glass_bgl,
            glass_pipeline,
            mask_bgl,
            mask_pipeline,
            effect_bgl,
            effect_pipeline,
            finish_bgl,
            finish_pipeline,
            accum_bgl,
            accum_pipeline,
            accum_resolve_pipeline,
            dummy_2d,
        })
    }

    /// Reads back an `Rgba8Unorm` texture to a tightly-packed `width * height * 4` RGBA vector.
    pub fn readback_texture(
        &self,
        texture: &wgpu::Texture,
        width: u32,
        height: u32,
        staging: &mut Option<StagingReadback>,
    ) -> Result<Vec<u8>, RenderError> {
        let needs_alloc = staging
            .as_ref()
            .is_none_or(|s| s.width != width || s.height != height);
        if needs_alloc {
            *staging = Some(StagingReadback::new(&self.device, width, height));
        }
        let st = staging.as_ref().expect("allocated");

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("kino-readback-copy"),
            });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &st.buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(st.padded_bpr),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(Some(encoder.finish()));

        let slice = st.buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv()
            .map_err(|_| RenderError::Render("readback channel closed".to_string()))?
            .map_err(|e| RenderError::Render(format!("staging buffer map failed: {e}")))?;

        let mapped = slice
            .get_mapped_range()
            .map_err(|e| RenderError::Render(format!("staging buffer map range failed: {e}")))?;
        let row_bytes = (width * 4) as usize;
        let stride = st.padded_bpr as usize;
        let mut out = vec![0u8; row_bytes * height as usize];
        for y in 0..(height as usize) {
            let src_start = y * stride;
            let dst_start = y * row_bytes;
            out[dst_start..dst_start + row_bytes]
                .copy_from_slice(&mapped[src_start..src_start + row_bytes]);
        }
        drop(mapped);
        st.buffer.unmap();
        Ok(out)
    }
}

fn uniform_entry(binding: u32, visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn tex2d_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn tex3d_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D3,
            multisampled: false,
        },
        count: None,
    }
}

fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn create_pipe(
    device: &wgpu::Device,
    label: &str,
    bgls: &[&wgpu::BindGroupLayout],
    shader: &wgpu::ShaderModule,
    vs_entry: &str,
    fs_entry: &str,
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
) -> wgpu::RenderPipeline {
    let opt_bgls: Vec<Option<&wgpu::BindGroupLayout>> = bgls.iter().copied().map(Some).collect();
    let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: &opt_bgls,
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&pl),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(vs_entry),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(fs_entry),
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

/// Minimal synchronous future executor avoiding nested tokio runtime issues.
fn block_on_simple<F: std::future::Future>(fut: F) -> F::Output {
    use std::task::{Context, Poll, Waker};
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    let mut pinned = Box::pin(fut);
    loop {
        match pinned.as_mut().poll(&mut cx) {
            Poll::Ready(out) => return out,
            Poll::Pending => std::thread::yield_now(),
        }
    }
}
