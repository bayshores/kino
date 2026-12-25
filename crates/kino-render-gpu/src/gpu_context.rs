//! Low-level `wgpu 31` device, compiled render pipelines, reusable offscreen render targets,
//! and aligned readback staging buffers for `kino-render-gpu`.

use std::sync::{Arc, Mutex, OnceLock};

use bytemuck::{Pod, Zeroable};
use kino_schema::ColorSpace;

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
    /// x = decode_srgb_src (0 or 1), y = is_linear_hdr (0 or 1), z = 0, w = 0
    pub color_flags: [f32; 4],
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
    /// x = is_linear_hdr (0 or 1), y = bloom_strength, z = exposure_gain, w = 0
    pub hdr: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Copy, Clone, Pod, Zeroable)]
pub struct BloomUniforms {
    /// x = texel_x, y = texel_y, z = threshold_or_radius, w = knee_or_weight
    pub params: [f32; 4],
    /// rgb = spectral tint, w = is_prefilter (1 on first downsample, 0 otherwise)
    pub tint: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Copy, Clone, Pod, Zeroable)]
pub struct AccumUniforms {
    pub params: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Copy, Clone, Pod, Zeroable)]
pub struct MaterialUniforms {
    /// x = kind (0=extrude, 1=chrome, 2=glass, 3=ink-bleed), y = depth_px, z = bevel_px, w = light_angle_rad
    pub p0: [f32; 4],
    /// x = roughness, y = metallic, z = refraction, w = intensity
    pub p1: [f32; 4],
    /// rgb = tint, a = has_tint (0 or 1)
    pub tint: [f32; 4],
    /// x = 1/width, y = 1/height, z = raster_scale, w = is_linear_hdr
    pub viewport: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Copy, Clone, Pod, Zeroable)]
pub struct ProceduralUniforms {
    pub color_a: [f32; 4],
    pub color_b: [f32; 4],
    pub color_c: [f32; 4],
    /// x = preset_id (0..4), y = time * speed, z = scale, w = detail
    pub p0: [f32; 4],
    /// x = contrast, y = seed, z = intensity, w = is_linear_hdr
    pub p1: [f32; 4],
    /// x = width, y = height, z = aspect, w = 0
    pub viewport: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Copy, Clone, Pod, Zeroable)]
pub struct DepthCutUniforms {
    /// x = z_threshold, y = feather, z = invert (0 or 1), w = dof_from_depth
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

/// Format-matched render pipeline bundle for either `Srgb` (`Rgba8Unorm`) or `LinearHdr`
/// (`Rgba16Float`) intermediate render targets.
pub struct PipelineSet {
    pub bg_pipeline: wgpu::RenderPipeline,
    pub layer_normal_pipeline: wgpu::RenderPipeline,
    pub layer_add_pipeline: wgpu::RenderPipeline,
    pub layer_blend_pipeline: wgpu::RenderPipeline,
    pub blur_pipeline: wgpu::RenderPipeline,
    pub glass_pipeline: wgpu::RenderPipeline,
    pub mask_pipeline: wgpu::RenderPipeline,
    pub effect_pipeline: wgpu::RenderPipeline,
    pub material_pipeline: wgpu::RenderPipeline,
    pub procedural_pipeline: wgpu::RenderPipeline,
    pub depth_cut_pipeline: wgpu::RenderPipeline,
    /// Fire, smoke and explosions: made when the first one is drawn (`GpuContext::burning`).
    burn_pipeline: OnceLock<wgpu::RenderPipeline>,
}

/// Holds the initialized `wgpu 31` device, queue, samplers, bind group layouts, and render
/// pipelines shared by `GpuCompositor`.
pub struct GpuContext {
    pub adapter_name: String,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    /// The first GPU failure nobody was waiting for (out of memory, a rejected shader). The next
    /// readback reports it; without this wgpu would end the whole app.
    fault: Arc<Mutex<Option<String>>>,
    pub linear_sampler: wgpu::Sampler,

    pub bg_bgl: wgpu::BindGroupLayout,
    pub layer_bgl: wgpu::BindGroupLayout,
    pub blur_bgl: wgpu::BindGroupLayout,
    pub glass_bgl: wgpu::BindGroupLayout,
    pub mask_bgl: wgpu::BindGroupLayout,
    pub effect_bgl: wgpu::BindGroupLayout,
    pub material_bgl: wgpu::BindGroupLayout,
    pub procedural_bgl: wgpu::BindGroupLayout,
    pub depth_cut_bgl: wgpu::BindGroupLayout,

    pub srgb_pipes: PipelineSet,
    pub hdr_pipes: PipelineSet,

    pub finish_bgl: wgpu::BindGroupLayout,
    pub finish_pipeline: wgpu::RenderPipeline,

    pub bloom_bgl: wgpu::BindGroupLayout,
    pub bloom_down_pipeline: wgpu::RenderPipeline,
    pub bloom_up_pipeline: wgpu::RenderPipeline,

    pub accum_bgl: wgpu::BindGroupLayout,
    pub accum_pipeline: wgpu::RenderPipeline,
    pub accum_resolve_pipeline: wgpu::RenderPipeline,

    pub dummy_2d: RenderTarget,
    /// The bursts of gas being worked out.
    pub(crate) gases: Mutex<crate::gas_gpu::Gases>,
}

/// Linux asks for no debug names on GPU objects. Naming one while another renderer is being made
/// on a second thread crashes inside the Vulkan loader (a segmentation fault, debug builds only).
fn instance_flags() -> wgpu::InstanceFlags {
    let mut flags = wgpu::InstanceFlags::from_build_config();
    if cfg!(target_os = "linux") {
        flags.remove(wgpu::InstanceFlags::DEBUG);
    }
    flags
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
            flags: instance_flags(),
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
        let usual = wgpu::Limits::default();
        // A GPU program that draws a place has 26 pictures within reach.
        let pictures = 28.min(adapter.limits().max_sampled_textures_per_shader_stage);
        let (device, queue) = block_on_simple(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("kino-render-gpu-device"),
            // Tells what a GPU program costs, and that one was stopped.
            required_features: adapter.features() & wgpu::Features::TIMESTAMP_QUERY,
            required_limits: wgpu::Limits {
                max_sampled_textures_per_shader_stage:
                    pictures.max(usual.max_sampled_textures_per_shader_stage),
                ..usual
            },
            ..Default::default()
        }))
        .map_err(|e| RenderError::Render(format!("failed to create wgpu device: {e}")))?;
        let fault = Arc::new(Mutex::new(None));
        let seen = Arc::clone(&fault);
        device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
            if let Ok(mut fault) = seen.lock() {
                fault.get_or_insert_with(|| error.to_string());
            }
        }));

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

        // 1. Bind group layouts shared across Srgb (Rgba8Unorm) and LinearHdr (Rgba16Float)
        let bg_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bg-bgl"),
            entries: &[uniform_entry(0, wgpu::ShaderStages::FRAGMENT)],
        });
        let layer_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("layer-bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT),
                tex2d_entry(1),
                tex2d_entry(2),
                sampler_entry(3),
            ],
        });
        let blur_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blur-bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::FRAGMENT),
                tex2d_entry(1),
                sampler_entry(2),
            ],
        });
        let glass_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("glass-bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::FRAGMENT),
                tex2d_entry(1),
                tex2d_entry(2),
                sampler_entry(3),
            ],
        });
        let mask_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mask-bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::FRAGMENT),
                tex2d_entry(1),
                tex2d_entry(2),
                sampler_entry(3),
            ],
        });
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
        let material_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("material-bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::FRAGMENT),
                tex2d_entry(1),
                tex2d_entry(2),
                sampler_entry(3),
            ],
        });
        let procedural_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("procedural-bgl"),
            entries: &[uniform_entry(0, wgpu::ShaderStages::FRAGMENT)],
        });
        let depth_cut_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("depth-cut-bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::FRAGMENT),
                tex2d_entry(1),
                tex2d_entry(2),
                tex2d_entry(3),
                sampler_entry(4),
            ],
        });

        let build_pipeline_set = |fmt: wgpu::TextureFormat, tag: &str| {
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
            PipelineSet {
                bg_pipeline: create_pipe(
                    &device,
                    &format!("bg-pipe-{tag}"),
                    &[&bg_bgl],
                    &shader,
                    "vs_fullscreen",
                    "fs_bg",
                    fmt,
                    None,
                ),
                layer_normal_pipeline: create_pipe(
                    &device,
                    &format!("layer-normal-pipe-{tag}"),
                    &[&layer_bgl],
                    &shader,
                    "vs_layer_quad",
                    "fs_layer_normal",
                    fmt,
                    Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                ),
                layer_add_pipeline: create_pipe(
                    &device,
                    &format!("layer-add-pipe-{tag}"),
                    &[&layer_bgl],
                    &shader,
                    "vs_layer_quad",
                    "fs_layer_normal",
                    fmt,
                    Some(add_blend),
                ),
                layer_blend_pipeline: create_pipe(
                    &device,
                    &format!("layer-blend-pipe-{tag}"),
                    &[&layer_bgl],
                    &shader,
                    "vs_layer_quad",
                    "fs_layer_blend",
                    fmt,
                    None,
                ),
                blur_pipeline: create_pipe(
                    &device,
                    &format!("blur-pipe-{tag}"),
                    &[&blur_bgl],
                    &shader,
                    "vs_fullscreen",
                    "fs_blur",
                    fmt,
                    None,
                ),
                glass_pipeline: create_pipe(
                    &device,
                    &format!("glass-pipe-{tag}"),
                    &[&glass_bgl],
                    &shader,
                    "vs_fullscreen",
                    "fs_glass",
                    fmt,
                    None,
                ),
                mask_pipeline: create_pipe(
                    &device,
                    &format!("mask-pipe-{tag}"),
                    &[&mask_bgl],
                    &shader,
                    "vs_fullscreen",
                    "fs_mask",
                    fmt,
                    None,
                ),
                effect_pipeline: create_pipe(
                    &device,
                    &format!("effect-uber-pipe-{tag}"),
                    &[&effect_bgl],
                    &shader,
                    "vs_fullscreen",
                    "fs_effect_uber",
                    fmt,
                    None,
                ),
                material_pipeline: create_pipe(
                    &device,
                    &format!("material-pipe-{tag}"),
                    &[&material_bgl],
                    &shader,
                    "vs_fullscreen",
                    "fs_material",
                    fmt,
                    None,
                ),
                procedural_pipeline: create_pipe(
                    &device,
                    &format!("procedural-pipe-{tag}"),
                    &[&procedural_bgl],
                    &shader,
                    "vs_fullscreen",
                    "fs_procedural",
                    fmt,
                    None,
                ),
                depth_cut_pipeline: create_pipe(
                    &device,
                    &format!("depth-cut-pipe-{tag}"),
                    &[&depth_cut_bgl],
                    &shader,
                    "vs_fullscreen",
                    "fs_depth_cut",
                    fmt,
                    None,
                ),
                burn_pipeline: OnceLock::new(),
            }
        };

        let srgb_pipes = build_pipeline_set(wgpu::TextureFormat::Rgba8Unorm, "srgb");
        let hdr_pipes = build_pipeline_set(wgpu::TextureFormat::Rgba16Float, "hdr");

        // 7. Scene Finish + AgX Tone-Map + Letterbox + Dithering -> Rgba8Unorm
        let finish_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("finish-bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::FRAGMENT),
                tex2d_entry(1),
                tex2d_entry(2),
                sampler_entry(3),
                tex2d_entry(4),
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

        // 8. Pyramidal HDR Bloom & Optical Halation (Rgba16Float downsample + additive tent upsample)
        let bloom_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bloom-bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::FRAGMENT),
                tex2d_entry(1),
                sampler_entry(2),
            ],
        });
        let bloom_add_blend = wgpu::BlendState {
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
        let bloom_down_pipeline = create_pipe(
            &device,
            "bloom-down-pipe",
            &[&bloom_bgl],
            &shader,
            "vs_fullscreen",
            "fs_bloom_down",
            wgpu::TextureFormat::Rgba16Float,
            None,
        );
        let bloom_up_pipeline = create_pipe(
            &device,
            "bloom-up-pipe",
            &[&bloom_bgl],
            &shader,
            "vs_fullscreen",
            "fs_bloom_up",
            wgpu::TextureFormat::Rgba16Float,
            Some(bloom_add_blend),
        );

        // 9. Multi-sample shutter accumulation (additive blend into Rgba16Float)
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
            fault,
            linear_sampler,
            bg_bgl,
            layer_bgl,
            blur_bgl,
            glass_bgl,
            mask_bgl,
            effect_bgl,
            material_bgl,
            procedural_bgl,
            depth_cut_bgl,
            srgb_pipes,
            hdr_pipes,
            finish_bgl,
            finish_pipeline,
            bloom_bgl,
            bloom_down_pipeline,
            bloom_up_pipeline,
            accum_bgl,
            accum_pipeline,
            accum_resolve_pipeline,
            dummy_2d,
            gases: Default::default(),
        })
    }

    pub fn pipes(&self, color_space: ColorSpace) -> &PipelineSet {
        match color_space {
            ColorSpace::Srgb => &self.srgb_pipes,
            ColorSpace::LinearHdr => &self.hdr_pipes,
        }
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
        if let Some(fault) = self.fault.lock().ok().and_then(|mut f| f.take()) {
            return Err(RenderError::Render(format!(
                "the GPU could not draw this frame: {fault}"
            )));
        }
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

impl GpuContext {
    /// The pipeline that draws an effect of this number.
    pub(crate) fn effect_pipe(&self, space: ColorSpace) -> &wgpu::RenderPipeline {
        &self.pipes(space).effect_pipeline
    }

    /// The one that draws fire, smoke and explosions.
    pub(crate) fn burn_pipe(&self, space: ColorSpace) -> &wgpu::RenderPipeline {
        self.pipes(space).burn_pipeline.get_or_init(|| {
            let shader = (self.device).create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("burn"),
                source: wgpu::ShaderSource::Wgsl(
                    concat!(
                        include_str!("burn_passes.wgsl"),
                        include_str!("gas_draw.wgsl")
                    )
                    .into(),
                ),
            });
            let fragment = wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_burn"),
                compilation_options: Default::default(),
                targets: &[Some(crate::compositor::target_format(space).into())],
            };
            (self.device).create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("burn"),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_burn"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(fragment),
                multiview_mask: None,
                cache: None,
            })
        })
    }
}

/// Minimal synchronous future executor avoiding nested tokio runtime issues.
pub(crate) fn block_on_simple<F: std::future::Future>(fut: F) -> F::Output {
    use std::task::{Context, Poll, Waker};
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    let mut pinned = std::pin::pin!(fut);
    loop {
        match pinned.as_mut().poll(&mut cx) {
            Poll::Ready(out) => return out,
            Poll::Pending => std::thread::yield_now(),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn linux_names_no_gpu_objects() {
        let names = super::instance_flags().contains(wgpu::InstanceFlags::DEBUG);
        assert!(!(cfg!(target_os = "linux") && names));
    }
}
