//! Zero-copy GPUI surface output: GPU-side 2-pass inverse Full-Range BT.601 RGB to NV12
//! (`R8Unorm` Y plane + `RG8Unorm` CbCr plane) straight into an `IOSurface`-backed `420f`
//! `CVPixelBuffer` on macOS, with a cross-platform stub on other targets.

const NV12_WGSL: &str = r#"
@group(0) @binding(0) var src_rgb: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_tri(@builtin(vertex_index) vid: u32) -> VOut {
    var pts = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 3.0, -1.0),
        vec2<f32>(-1.0,  3.0),
    );
    var uvs = array<vec2<f32>, 3>(
        vec2<f32>(0.0, 1.0),
        vec2<f32>(2.0, 1.0),
        vec2<f32>(0.0, -1.0),
    );
    var out: VOut;
    out.pos = vec4<f32>(pts[vid], 0.0, 1.0);
    out.uv = uvs[vid];
    return out;
}

@fragment
fn fs_luma(in: VOut) -> @location(0) vec4<f32> {
    let c = textureSample(src_rgb, samp, in.uv).rgb;
    let y = clamp(0.299 * c.r + 0.587 * c.g + 0.114 * c.b, 0.0, 1.0);
    return vec4<f32>(y, 0.0, 0.0, 1.0);
}

@fragment
fn fs_chroma(in: VOut) -> @location(0) vec4<f32> {
    let c = textureSample(src_rgb, samp, in.uv).rgb;
    let cb = clamp(-0.168736 * c.r - 0.331264 * c.g + 0.500000 * c.b + 0.5, 0.0, 1.0);
    let cr = clamp( 0.500000 * c.r - 0.418688 * c.g - 0.081312 * c.b + 0.5, 0.0, 1.0);
    return vec4<f32>(cb, cr, 0.0, 1.0);
}
"#;

#[cfg(target_os = "macos")]
mod macos {
    use std::ptr;

    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2_core_foundation::{CFBoolean, CFDictionary, CFRetained, CFType};
    use objc2_core_video::{
        CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetIOSurface,
        kCVPixelBufferIOSurfacePropertiesKey, kCVPixelBufferMetalCompatibilityKey,
        kCVPixelFormatType_420YpCbCr8BiPlanarFullRange, kCVReturnSuccess,
    };
    use objc2_metal::{
        MTLDevice, MTLPixelFormat, MTLStorageMode, MTLTexture, MTLTextureDescriptor,
        MTLTextureType, MTLTextureUsage,
    };

    use super::NV12_WGSL;
    use crate::RenderError;

    /// An `IOSurface`-backed `420f` Full-Range NV12 `CVPixelBuffer` wrapped as two zero-copy
    /// Metal `wgpu::Texture` planes (`Y` and `CbCr`) ready for GPUI `surface()` display.
    pub struct ZeroCopyNv12Surface {
        pub width: u32,
        pub height: u32,
        pixel_buffer: CFRetained<CVPixelBuffer>,
        _y_texture: wgpu::Texture,
        _cbcr_texture: wgpu::Texture,
        y_view: wgpu::TextureView,
        cbcr_view: wgpu::TextureView,
    }

    impl ZeroCopyNv12Surface {
        /// Allocates an `IOSurface`-backed `420f` `CVPixelBuffer` (even dimensions) and wraps
        /// plane 0 (`R8Unorm`) and plane 1 (`Rg8Unorm`) directly on `device`.
        pub fn new(device: &wgpu::Device, width: u32, height: u32) -> Result<Self, RenderError> {
            let w = (width.max(2) + 1) & !1;
            let h = (height.max(2) + 1) & !1;
            let pixel_buffer = allocate_iosurface_nv12(w as usize, h as usize)?;

            let mtl_device = unsafe {
                device
                    .as_hal::<wgpu::hal::api::Metal>()
                    .ok_or_else(|| {
                        RenderError::Render(
                            "ZeroCopyNv12Surface requires the wgpu Metal backend".to_string(),
                        )
                    })?
                    .raw_device()
                    .clone()
            };

            let y_texture = wrap_plane(
                device,
                &mtl_device,
                &pixel_buffer,
                0,
                w,
                h,
                MTLPixelFormat::R8Unorm,
                wgpu::TextureFormat::R8Unorm,
                "kino-nv12-y",
            )?;
            let cbcr_texture = wrap_plane(
                device,
                &mtl_device,
                &pixel_buffer,
                1,
                w / 2,
                h / 2,
                MTLPixelFormat::RG8Unorm,
                wgpu::TextureFormat::Rg8Unorm,
                "kino-nv12-cbcr",
            )?;
            let y_view = y_texture.create_view(&wgpu::TextureViewDescriptor::default());
            let cbcr_view = cbcr_texture.create_view(&wgpu::TextureViewDescriptor::default());

            Ok(Self {
                width: w,
                height: h,
                pixel_buffer,
                _y_texture: y_texture,
                _cbcr_texture: cbcr_texture,
                y_view,
                cbcr_view,
            })
        }

        /// Returns a retained handle to the underlying `CVPixelBuffer` for GPUI `surface()`.
        pub fn pixel_buffer(&self) -> CFRetained<CVPixelBuffer> {
            self.pixel_buffer.clone()
        }

        /// Returns the raw `CVPixelBuffer` reference.
        pub fn pixel_buffer_ref(&self) -> &CVPixelBuffer {
            &self.pixel_buffer
        }
    }

    /// Reusable GPU 2-pass RGB -> NV12 encoder targeting a `ZeroCopyNv12Surface`.
    pub struct Nv12SurfaceEncoder {
        bgl: wgpu::BindGroupLayout,
        sampler: wgpu::Sampler,
        y_pipeline: wgpu::RenderPipeline,
        cbcr_pipeline: wgpu::RenderPipeline,
    }

    impl Nv12SurfaceEncoder {
        pub fn new(device: &wgpu::Device) -> Self {
            let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("kino-nv12-bgl"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("kino-nv12-pl"),
                bind_group_layouts: &[Some(&bgl)],
                immediate_size: 0,
            });
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("kino-nv12-wgsl"),
                source: wgpu::ShaderSource::Wgsl(NV12_WGSL.into()),
            });
            let make = |label: &str, entry: &str, format: wgpu::TextureFormat| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(&pl),
                    vertex: wgpu::VertexState {
                        module: &shader,
                        entry_point: Some("vs_tri"),
                        compilation_options: Default::default(),
                        buffers: &[],
                    },
                    primitive: wgpu::PrimitiveState::default(),
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: &shader,
                        entry_point: Some(entry),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format,
                            blend: None,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    multiview_mask: None,
                    cache: None,
                })
            };
            let y_pipeline = make("kino-nv12-y-pipe", "fs_luma", wgpu::TextureFormat::R8Unorm);
            let cbcr_pipeline = make(
                "kino-nv12-cbcr-pipe",
                "fs_chroma",
                wgpu::TextureFormat::Rg8Unorm,
            );
            let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("kino-nv12-sampler"),
                address_mode_u: wgpu::AddressMode::ClampToEdge,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            });
            Self {
                bgl,
                sampler,
                y_pipeline,
                cbcr_pipeline,
            }
        }

        /// Encodes `src_rgba_view` directly into `surface`'s Y and CbCr `IOSurface` planes.
        pub fn encode_into(
            &self,
            device: &wgpu::Device,
            encoder: &mut wgpu::CommandEncoder,
            src_rgba_view: &wgpu::TextureView,
            surface: &ZeroCopyNv12Surface,
        ) {
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("kino-nv12-bg"),
                layout: &self.bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(src_rgba_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            });
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("kino-nv12-y-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &surface.y_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::DontCare(unsafe {
                                wgpu::LoadOpDontCare::enabled()
                            }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_bind_group(0, &bg, &[]);
                pass.set_pipeline(&self.y_pipeline);
                pass.draw(0..3, 0..1);
            }
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("kino-nv12-cbcr-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &surface.cbcr_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::DontCare(unsafe {
                                wgpu::LoadOpDontCare::enabled()
                            }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_bind_group(0, &bg, &[]);
                pass.set_pipeline(&self.cbcr_pipeline);
                pass.draw(0..3, 0..1);
            }
        }
    }

    fn allocate_iosurface_nv12(
        width: usize,
        height: usize,
    ) -> Result<CFRetained<CVPixelBuffer>, RenderError> {
        let io_key = unsafe { kCVPixelBufferIOSurfacePropertiesKey };
        let metal_key = unsafe { kCVPixelBufferMetalCompatibilityKey };
        let empty = CFDictionary::<CFType, CFType>::empty();
        let cf_true = CFBoolean::new(true);
        let keys: [&CFType; 2] = [io_key.as_ref(), metal_key.as_ref()];
        let vals: [&CFType; 2] = [empty.as_ref(), cf_true.as_ref()];
        let attrs = CFDictionary::from_slices(&keys, &vals);

        let mut raw = ptr::null_mut();
        let status = unsafe {
            CVPixelBufferCreate(
                None,
                width,
                height,
                kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
                Some(attrs.as_opaque()),
                ptr::NonNull::from(&mut raw),
            )
        };
        if status != kCVReturnSuccess {
            return Err(RenderError::Render(format!(
                "CVPixelBufferCreate(420f) failed with status {status}"
            )));
        }
        let non_null = ptr::NonNull::new(raw)
            .ok_or_else(|| RenderError::Render("CVPixelBufferCreate returned null".to_string()))?;
        Ok(unsafe { CFRetained::from_raw(non_null) })
    }

    #[allow(clippy::too_many_arguments)]
    fn wrap_plane(
        device: &wgpu::Device,
        mtl_device: &ProtocolObject<dyn MTLDevice>,
        pixel_buffer: &CVPixelBuffer,
        plane: usize,
        width: u32,
        height: u32,
        mtl_format: MTLPixelFormat,
        wgpu_format: wgpu::TextureFormat,
        label: &str,
    ) -> Result<wgpu::Texture, RenderError> {
        let io_surface = CVPixelBufferGetIOSurface(Some(pixel_buffer)).ok_or_else(|| {
            RenderError::Render("CVPixelBuffer has no backing IOSurface".to_string())
        })?;
        let desc = MTLTextureDescriptor::new();
        desc.setTextureType(MTLTextureType::Type2D);
        desc.setPixelFormat(mtl_format);
        unsafe {
            desc.setWidth(width as usize);
            desc.setHeight(height as usize);
        }
        desc.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
        desc.setStorageMode(MTLStorageMode::Shared);

        let mtl_tex: Retained<ProtocolObject<dyn MTLTexture>> = mtl_device
            .newTextureWithDescriptor_iosurface_plane(&desc, &io_surface, plane)
            .ok_or_else(|| {
                RenderError::Render(format!(
                    "MTLDevice::newTextureWithDescriptor_iosurface_plane failed on plane {plane}"
                ))
            })?;

        let hal_tex = unsafe {
            wgpu::hal::metal::Device::texture_from_raw(
                mtl_tex,
                wgpu_format,
                MTLTextureType::Type2D,
                1,
                1,
                wgpu::hal::CopyExtent {
                    width,
                    height,
                    depth: 1,
                },
                None,
            )
        };

        Ok(unsafe {
            device.create_texture_from_hal::<wgpu::hal::api::Metal>(
                hal_tex,
                &wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu_format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                },
                wgpu::wgt::TextureUses::COLOR_TARGET,
                false,
            )
        })
    }
}

#[cfg(target_os = "macos")]
pub use macos::{Nv12SurfaceEncoder, ZeroCopyNv12Surface};

#[cfg(not(target_os = "macos"))]
mod stub {
    use crate::RenderError;

    /// Cross-platform stub for platforms without macOS `IOSurface`/`CVPixelBuffer`.
    pub struct ZeroCopyNv12Surface {
        pub width: u32,
        pub height: u32,
    }

    impl ZeroCopyNv12Surface {
        pub fn new(_device: &wgpu::Device, _width: u32, _height: u32) -> Result<Self, RenderError> {
            Err(RenderError::Render(
                "ZeroCopyNv12Surface is only available on macOS".to_string(),
            ))
        }
    }

    pub struct Nv12SurfaceEncoder;

    impl Nv12SurfaceEncoder {
        pub fn new(_device: &wgpu::Device) -> Self {
            Self
        }

        pub fn encode_into(
            &self,
            _device: &wgpu::Device,
            _encoder: &mut wgpu::CommandEncoder,
            _src_rgba_view: &wgpu::TextureView,
            _surface: &ZeroCopyNv12Surface,
        ) {
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub use stub::{Nv12SurfaceEncoder, ZeroCopyNv12Surface};

/// Utility returning whether zero-copy NV12 `IOSurface` output is supported on this target.
pub const fn supports_zero_copy_nv12() -> bool {
    cfg!(target_os = "macos")
}

/// CPU reference Full-Range BT.601 RGB -> YCbCr conversion matching the GPU WGSL shader.
pub fn rgb_to_bt601_full(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
    let rf = r as f32 / 255.0;
    let gf = g as f32 / 255.0;
    let bf = b as f32 / 255.0;
    let y = (0.299 * rf + 0.587 * gf + 0.114 * bf).clamp(0.0, 1.0);
    let cb = (-0.168_736 * rf - 0.331_264 * gf + 0.500_000 * bf + 0.5).clamp(0.0, 1.0);
    let cr = (0.500_000 * rf - 0.418_688 * gf - 0.081_312 * bf + 0.5).clamp(0.0, 1.0);
    (
        (y * 255.0).round() as u8,
        (cb * 255.0).round() as u8,
        (cr * 255.0).round() as u8,
    )
}

#[allow(dead_code)]
fn _keep_wgsl_used() -> &'static str {
    NV12_WGSL
}
