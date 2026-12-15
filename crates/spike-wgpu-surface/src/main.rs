//! Phase 0 Spike B:
//! 1. Proof 1: wgpu 31 Metal 4x4 perspective quad + 3D LUT (texture_3d) + resvg 0.49
//!    vector overlay + zero-copy GPU RGB->NV12 encode into an IOSurface-backed CVPixelBuffer.
//! 2. Proof 2: GPUI 0.3.0 focus-free offscreen Metal screenshot via HeadlessAppContext +
//!    gpui_platform::current_headless_renderer() (MetalHeadlessRenderer) compositing the live
//!    zero-copy NV12 CVPixelBuffer through GPUI's native `surface()` element.

use std::fs::{self, File};
use std::io::BufWriter;
use std::path::Path;
use std::ptr;
use std::sync::Arc;
use std::time::Instant;

use gpui::{
    App, AppContext, Context, HeadlessAppContext, ObjectFit, Render, Window, div, prelude::*, px,
    rgb, size, surface,
};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_core_foundation::{CFBoolean, CFDictionary, CFRetained, CFType};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetIOSurface,
    kCVPixelBufferIOSurfacePropertiesKey, kCVPixelBufferMetalCompatibilityKey,
    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange, kCVReturnSuccess,
};
use objc2_metal::{
    MTLDevice, MTLPixelFormat, MTLStorageMode, MTLTexture, MTLTextureDescriptor, MTLTextureType,
    MTLTextureUsage,
};

const WGPU_WIDTH: u32 = 1280;
const WGPU_HEIGHT: u32 = 720;
const LUT_SIZE: u32 = 17;
const BENCH_WARMUP_FRAMES: u32 = 3;
const BENCH_FRAMES: u32 = 30;

const WGPU_PNG_NAME: &str = "spike-b-wgpu.png";
const GPUI_PNG_NAME: &str = "spike-b-gpui.png";

/// Where a proof image is saved: the system's temporary folder, so it works on any machine.
fn proof_png_path(name: &str) -> String {
    std::env::temp_dir()
        .join("kino-spike-wgpu")
        .join(name)
        .to_string_lossy()
        .into_owned()
}

const SHADER_WGSL: &str = r#"
struct Uniforms {
    mvp: mat4x4<f32>,
    params: vec4<f32>, // x = time_rad, y = width, z = height, w = lut_strength
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var lut_tex: texture_3d<f32>;
@group(0) @binding(2) var overlay_tex: texture_2d<f32>;
@group(0) @binding(3) var linear_sampler: sampler;

struct FsTriOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_fullscreen(@builtin(vertex_index) vid: u32) -> FsTriOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 3.0, -1.0),
        vec2<f32>(-1.0,  3.0),
    );
    var uvs = array<vec2<f32>, 3>(
        vec2<f32>(0.0, 1.0),
        vec2<f32>(2.0, 1.0),
        vec2<f32>(0.0, -1.0),
    );
    var out: FsTriOut;
    out.pos = vec4<f32>(positions[vid], 0.0, 1.0);
    out.uv = uvs[vid];
    return out;
}

@fragment
fn fs_bg(in: FsTriOut) -> @location(0) vec4<f32> {
    let centered = (in.uv - vec2<f32>(0.5, 0.5)) * vec2<f32>(1.7777, 1.0);
    let radial = clamp(1.0 - dot(centered, centered) * 0.85, 0.0, 1.0);
    var col = mix(vec3<f32>(0.035, 0.038, 0.045), vec3<f32>(0.105, 0.112, 0.132), radial);

    // Subtle studio calibration grid on the backdrop.
    let px_coord = in.uv * vec2<f32>(u.params.y, u.params.z);
    let gx = abs(fract(px_coord.x / 64.0 + 0.5) - 0.5) * 64.0;
    let gy = abs(fract(px_coord.y / 64.0 + 0.5) - 0.5) * 64.0;
    let line = 1.0 - smoothstep(0.0, 1.2, min(gx, gy));
    col += vec3<f32>(0.045, 0.048, 0.055) * line * radial;

    // Warm rim glow behind the 3D card.
    let glow = exp(-dot(centered - vec2<f32>(0.0, -0.02), centered - vec2<f32>(0.0, -0.02)) * 3.8);
    col += vec3<f32>(0.18, 0.14, 0.02) * glow * 0.55;
    return vec4<f32>(col, 1.0);
}

struct QuadOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_quad(@builtin(vertex_index) vid: u32) -> QuadOut {
    // 16:9 3D motion card centered at origin.
    let hx = 1.18;
    let hy = 0.664;
    var verts = array<vec3<f32>, 6>(
        vec3<f32>(-hx,  hy, 0.0),
        vec3<f32>(-hx, -hy, 0.0),
        vec3<f32>( hx, -hy, 0.0),
        vec3<f32>(-hx,  hy, 0.0),
        vec3<f32>( hx, -hy, 0.0),
        vec3<f32>( hx,  hy, 0.0),
    );
    var uvs = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(1.0, 0.0),
    );
    var out: QuadOut;
    out.pos = u.mvp * vec4<f32>(verts[vid], 1.0);
    out.uv = uvs[vid];
    return out;
}

@fragment
fn fs_quad(in: QuadOut) -> @location(0) vec4<f32> {
    let uv = in.uv;
    let t = u.params.x;

    // Procedural motion-design artwork on the 3D perspective card.
    let p = (uv - vec2<f32>(0.5, 0.5)) * vec2<f32>(1.7777, 1.0);
    let wave = sin(p.x * 4.5 + t * 1.5) * 0.18 + cos(p.y * 5.0 - t) * 0.12;

    let sky = mix(vec3<f32>(0.07, 0.14, 0.24), vec3<f32>(0.09, 0.42, 0.50), clamp(uv.x * 0.85 + 0.15, 0.0, 1.0));
    let warm = mix(vec3<f32>(0.88, 0.34, 0.14), vec3<f32>(0.97, 0.83, 0.09), clamp(uv.x, 0.0, 1.0));
    let ribbon_mask = smoothstep(-0.08, 0.08, p.y - wave);
    var base = mix(warm, sky, ribbon_mask);

    // Concentric geometric rings on the left third.
    let ring_center = vec2<f32>(-0.36, -0.02);
    let dist = length(p - ring_center);
    let ring_band = smoothstep(0.015, 0.0, abs(fract(dist * 7.5) - 0.5) - 0.36) * smoothstep(0.46, 0.08, dist);
    base = mix(base, vec3<f32>(0.98, 0.96, 0.90), ring_band * 0.82);

    // Bold studio color calibration swatches on lower right of card.
    if (uv.y > 0.78 && uv.y < 0.90 && uv.x > 0.52 && uv.x < 0.94) {
        let idx = i32(floor((uv.x - 0.52) / 0.07));
        if (idx == 0) { base = vec3<f32>(0.968, 0.831, 0.090); } // Kino yellow
        else if (idx == 1) { base = vec3<f32>(0.94, 0.36, 0.20); }
        else if (idx == 2) { base = vec3<f32>(0.12, 0.78, 0.68); }
        else if (idx == 3) { base = vec3<f32>(0.22, 0.56, 0.92); }
        else if (idx == 4) { base = vec3<f32>(0.92, 0.92, 0.94); }
        else { base = vec3<f32>(0.10, 0.10, 0.12); }
    }

    // Apply real 17x17x17 3D LUT lookup with half-texel inset for exact trilinear bounds.
    let lut_scale = f32(17u - 1u) / 17.0;
    let lut_offset = 0.5 / 17.0;
    let lut_coord = clamp(base, vec3<f32>(0.0), vec3<f32>(1.0)) * lut_scale + vec3<f32>(lut_offset);
    let graded = textureSample(lut_tex, linear_sampler, lut_coord).rgb;
    var col = mix(base, graded, u.params.w);

    // Crisp specular edge border on the 3D card.
    let edge_x = min(uv.x, 1.0 - uv.x);
    let edge_y = min(uv.y, 1.0 - uv.y);
    let border = 1.0 - smoothstep(0.004, 0.011, min(edge_x, edge_y * 1.7777));
    col = mix(col, vec3<f32>(0.968, 0.831, 0.090), border * 0.95);

    return vec4<f32>(col, 1.0);
}

@fragment
fn fs_overlay(in: FsTriOut) -> @location(0) vec4<f32> {
    // resvg/tiny-skia outputs premultiplied RGBA; blend pipeline uses One / OneMinusSrcAlpha.
    return textureSample(overlay_tex, linear_sampler, in.uv);
}
"#;

const NV12_CONVERT_WGSL: &str = r#"
@group(0) @binding(0) var rgb_tex: texture_2d<f32>;
@group(0) @binding(1) var linear_sampler: sampler;

struct FsTriOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_fullscreen(@builtin(vertex_index) vid: u32) -> FsTriOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 3.0, -1.0),
        vec2<f32>(-1.0,  3.0),
    );
    var uvs = array<vec2<f32>, 3>(
        vec2<f32>(0.0, 1.0),
        vec2<f32>(2.0, 1.0),
        vec2<f32>(0.0, -1.0),
    );
    var out: FsTriOut;
    out.pos = vec4<f32>(positions[vid], 0.0, 1.0);
    out.uv = uvs[vid];
    return out;
}

// Exact inverse of GPUI 0.3.0 MetalRenderer's Full-Range BT.601 surface_fragment matrix
// (gpui_platform_apple/src/shaders.metal lines 959-963).
@fragment
fn fs_y(in: FsTriOut) -> @location(0) vec4<f32> {
    let rgb = textureSample(rgb_tex, linear_sampler, in.uv).rgb;
    let y = clamp(0.299000 * rgb.r + 0.587000 * rgb.g + 0.114000 * rgb.b, 0.0, 1.0);
    return vec4<f32>(y, 0.0, 0.0, 1.0);
}

@fragment
fn fs_cbcr(in: FsTriOut) -> @location(0) vec4<f32> {
    let rgb = textureSample(rgb_tex, linear_sampler, in.uv).rgb;
    let cb = clamp(-0.168736 * rgb.r - 0.331264 * rgb.g + 0.500000 * rgb.b + 0.5, 0.0, 1.0);
    let cr = clamp( 0.500000 * rgb.r - 0.418688 * rgb.g - 0.081312 * rgb.b + 0.5, 0.0, 1.0);
    return vec4<f32>(cb, cr, 0.0, 1.0);
}
"#;

#[repr(C)]
#[derive(Copy, Clone)]
struct Uniforms {
    mvp: [[f32; 4]; 4],
    params: [f32; 4],
}

fn uniforms_as_bytes(u: &Uniforms) -> &[u8] {
    unsafe {
        std::slice::from_raw_parts(
            (u as *const Uniforms).cast::<u8>(),
            std::mem::size_of::<Uniforms>(),
        )
    }
}

fn mat4_mul(a: [[f32; 4]; 4], b: [[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut out = [[0.0f32; 4]; 4];
    for c in 0..4 {
        for r in 0..4 {
            out[c][r] =
                a[0][r] * b[c][0] + a[1][r] * b[c][1] + a[2][r] * b[c][2] + a[3][r] * b[c][3];
        }
    }
    out
}

fn mat4_perspective(fov_y_rad: f32, aspect: f32, near: f32, far: f32) -> [[f32; 4]; 4] {
    let f = 1.0 / (fov_y_rad * 0.5).tan();
    let nf = 1.0 / (near - far);
    [
        [f / aspect, 0.0, 0.0, 0.0],
        [0.0, f, 0.0, 0.0],
        [0.0, 0.0, far * nf, -1.0],
        [0.0, 0.0, near * far * nf, 0.0],
    ]
}

fn mat4_translate(x: f32, y: f32, z: f32) -> [[f32; 4]; 4] {
    [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [x, y, z, 1.0],
    ]
}

fn mat4_rot_y(rad: f32) -> [[f32; 4]; 4] {
    let (s, c) = rad.sin_cos();
    [
        [c, 0.0, -s, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [s, 0.0, c, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

fn mat4_rot_x(rad: f32) -> [[f32; 4]; 4] {
    let (s, c) = rad.sin_cos();
    [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, c, s, 0.0],
        [0.0, -s, c, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

fn build_mvp(yaw_rad: f32, pitch_rad: f32) -> [[f32; 4]; 4] {
    let proj = mat4_perspective(
        40.0_f32.to_radians(),
        WGPU_WIDTH as f32 / WGPU_HEIGHT as f32,
        0.1,
        20.0,
    );
    let view = mat4_translate(0.0, 0.0, -2.55);
    let model = mat4_mul(mat4_rot_y(yaw_rad), mat4_rot_x(pitch_rad));
    mat4_mul(proj, mat4_mul(view, model))
}

/// Builds a 17x17x17 cinematic film 3D LUT (subtle S-curve + cool shadows / warm gold highlights).
fn build_3d_lut_rgba() -> Vec<u8> {
    let n = LUT_SIZE as usize;
    let mut data = Vec::with_capacity(n * n * n * 4);
    for b_idx in 0..n {
        let b = b_idx as f32 / (n - 1) as f32;
        for g_idx in 0..n {
            let g = g_idx as f32 / (n - 1) as f32;
            for r_idx in 0..n {
                let r = r_idx as f32 / (n - 1) as f32;
                let s_curve = |v: f32| {
                    let s = v * v * (3.0 - 2.0 * v);
                    v * 0.72 + s * 0.28
                };
                let luma = 0.299 * r + 0.587 * g + 0.114 * b;
                let shadow_w = (1.0 - luma).powf(2.0);
                let high_w = luma.powf(2.0);

                let ro = (s_curve(r) + high_w * 0.055 - shadow_w * 0.020).clamp(0.0, 1.0);
                let go = (s_curve(g) + high_w * 0.025 + shadow_w * 0.010).clamp(0.0, 1.0);
                let bo = (s_curve(b) - high_w * 0.035 + shadow_w * 0.055).clamp(0.0, 1.0);

                data.push((ro * 255.0).round() as u8);
                data.push((go * 255.0).round() as u8);
                data.push((bo * 255.0).round() as u8);
                data.push(255);
            }
        }
    }
    data
}

/// Rasterizes a crisp 1280x720 vector HUD overlay using resvg 0.49 + usvg 0.49 + tiny-skia 0.12.
fn rasterize_resvg_overlay(width: u32, height: u32) -> Vec<u8> {
    let svg_markup = r##"<svg xmlns="http://www.w3.org/2000/svg" width="1280" height="720" viewBox="0 0 1280 720">
  <!-- Safe-area viewfinder corner brackets -->
  <g stroke="#f7d417" stroke-width="3" fill="none" stroke-linecap="square" opacity="0.95">
    <path d="M 48 96 L 48 48 L 96 48"/>
    <path d="M 1184 48 L 1232 48 L 1232 96"/>
    <path d="M 48 624 L 48 672 L 96 672"/>
    <path d="M 1184 672 L 1232 672 L 1232 624"/>
  </g>
  <!-- Center subtle studio crosshair -->
  <g stroke="#ffffff" stroke-width="1.5" opacity="0.45">
    <line x1="624" y1="360" x2="634" y2="360"/>
    <line x1="646" y1="360" x2="656" y2="360"/>
    <line x1="640" y1="344" x2="640" y2="354"/>
    <line x1="640" y1="366" x2="640" y2="376"/>
  </g>
  <!-- Top-left vector pill badge -->
  <rect x="68" y="64" width="212" height="36" rx="18" fill="#121212" fill-opacity="0.82" stroke="#f7d417" stroke-width="1.5"/>
  <circle cx="92" cy="82" r="6" fill="#f7d417"/>
  <!-- Geometric play emblem + vector bars -->
  <polygon points="112,74 126,82 112,90" fill="#ffffff"/>
  <rect x="140" y="76" width="26" height="4" rx="2" fill="#f7d417"/>
  <rect x="140" y="84" width="52" height="4" rx="2" fill="#d4d4d8"/>
  <rect x="204" y="76" width="58" height="12" rx="6" fill="#2dd4bf" fill-opacity="0.28" stroke="#2dd4bf" stroke-width="1.2"/>
  <!-- Bottom-right vector waveform meters -->
  <rect x="1032" y="618" width="180" height="38" rx="8" fill="#121212" fill-opacity="0.82" stroke="#3f3f46" stroke-width="1.2"/>
  <g fill="#f7d417">
    <rect x="1048" y="638" width="6" height="10" rx="2"/>
    <rect x="1060" y="630" width="6" height="18" rx="2"/>
    <rect x="1072" y="625" width="6" height="23" rx="2"/>
    <rect x="1084" y="633" width="6" height="15" rx="2"/>
    <rect x="1096" y="627" width="6" height="21" rx="2"/>
    <rect x="1108" y="636" width="6" height="12" rx="2"/>
    <rect x="1120" y="628" width="6" height="20" rx="2"/>
    <rect x="1132" y="624" width="6" height="24" rx="2"/>
  </g>
  <g fill="#2dd4bf">
    <rect x="1148" y="634" width="6" height="14" rx="2"/>
    <rect x="1160" y="629" width="6" height="19" rx="2"/>
    <rect x="1172" y="636" width="6" height="12" rx="2"/>
    <rect x="1184" y="631" width="6" height="17" rx="2"/>
    <rect x="1196" y="638" width="6" height="10" rx="2"/>
  </g>
</svg>"##;

    let options = usvg::Options::default();
    let tree = usvg::Tree::from_str(svg_markup, &options).expect("valid SVG markup");
    let mut pixmap = tiny_skia::Pixmap::new(width, height).expect("allocate pixmap");
    resvg::render(
        &tree,
        tiny_skia::Transform::identity(),
        &mut pixmap.as_mut(),
    );
    pixmap.take()
}

/// Allocates an IOSurface-backed, Metal-compatible NV12 Full-Range CVPixelBuffer
/// matching GPUI 0.3.0 MetalRenderer::draw_surfaces() requirements.
fn create_iosurface_nv12_pixel_buffer(width: usize, height: usize) -> CFRetained<CVPixelBuffer> {
    let io_surface_key = unsafe { kCVPixelBufferIOSurfacePropertiesKey };
    let metal_compat_key = unsafe { kCVPixelBufferMetalCompatibilityKey };
    let empty_dict = CFDictionary::<CFType, CFType>::empty();
    let cf_true = CFBoolean::new(true);

    let keys: [&CFType; 2] = [io_surface_key.as_ref(), metal_compat_key.as_ref()];
    let vals: [&CFType; 2] = [empty_dict.as_ref(), cf_true.as_ref()];
    let attributes = CFDictionary::from_slices(&keys, &vals);

    let mut raw_buf = ptr::null_mut();
    let status = unsafe {
        CVPixelBufferCreate(
            None,
            width,
            height,
            kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
            Some(attributes.as_opaque()),
            ptr::NonNull::from(&mut raw_buf),
        )
    };
    assert_eq!(
        status, kCVReturnSuccess,
        "CVPixelBufferCreate NV12 failed: {status}"
    );
    let non_null = ptr::NonNull::new(raw_buf).expect("non-null CVPixelBuffer");
    unsafe { CFRetained::from_raw(non_null) }
}

/// Wraps one plane of an IOSurface-backed CVPixelBuffer as a zero-copy wgpu::Texture on Metal.
#[allow(clippy::too_many_arguments)]
fn wrap_iosurface_plane_in_wgpu(
    device: &wgpu::Device,
    mtl_device: &ProtocolObject<dyn MTLDevice>,
    pixel_buffer: &CVPixelBuffer,
    plane: usize,
    width: u32,
    height: u32,
    mtl_format: MTLPixelFormat,
    wgpu_format: wgpu::TextureFormat,
    label: &str,
) -> wgpu::Texture {
    let io_surface = CVPixelBufferGetIOSurface(Some(pixel_buffer))
        .expect("CVPixelBuffer must be backed by an IOSurface");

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
        .expect("newTextureWithDescriptor:iosurface:plane failed");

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

    unsafe {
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
    }
}

fn save_rgba_png(path: &str, width: u32, height: u32, rgba: &[u8]) {
    if let Some(parent) = Path::new(path).parent() {
        fs::create_dir_all(parent).expect("create output directory");
    }
    let file = File::create(path).expect("create png file");
    let writer = BufWriter::new(file);
    let mut encoder = png::Encoder::new(writer, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut png_writer = encoder.write_header().expect("write png header");
    png_writer.write_image_data(rgba).expect("write png pixels");
}

struct WgpuProofResult {
    pixel_buffer: CFRetained<CVPixelBuffer>,
    adapter_name: String,
    rgb_avg_ms: f64,
    full_avg_ms: f64,
    full_min_ms: f64,
    full_max_ms: f64,
}

fn run_wgpu_proof() -> WgpuProofResult {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::METAL,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });

    let adapter = gpui::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        apply_limit_buckets: false,
    }))
    .expect("Metal adapter must be available on macOS");

    let adapter_name = adapter.get_info().name.clone();
    let (device, queue) = gpui::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("spike-b-metal-device"),
        ..Default::default()
    }))
    .expect("request wgpu Metal device");

    // 1. Upload 17x17x17 3D LUT texture.
    let lut_bytes = build_3d_lut_rgba();
    let lut_texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("film-3d-lut"),
        size: wgpu::Extent3d {
            width: LUT_SIZE,
            height: LUT_SIZE,
            depth_or_array_layers: LUT_SIZE,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D3,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &lut_texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &lut_bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(LUT_SIZE * 4),
            rows_per_image: Some(LUT_SIZE),
        },
        wgpu::Extent3d {
            width: LUT_SIZE,
            height: LUT_SIZE,
            depth_or_array_layers: LUT_SIZE,
        },
    );
    let lut_view = lut_texture.create_view(&wgpu::TextureViewDescriptor::default());

    // 2. Rasterize resvg 0.49 vector overlay and upload.
    let overlay_bytes = rasterize_resvg_overlay(WGPU_WIDTH, WGPU_HEIGHT);
    let overlay_texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("resvg-vector-overlay"),
        size: wgpu::Extent3d {
            width: WGPU_WIDTH,
            height: WGPU_HEIGHT,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &overlay_texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &overlay_bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(WGPU_WIDTH * 4),
            rows_per_image: Some(WGPU_HEIGHT),
        },
        wgpu::Extent3d {
            width: WGPU_WIDTH,
            height: WGPU_HEIGHT,
            depth_or_array_layers: 1,
        },
    );
    let overlay_view = overlay_texture.create_view(&wgpu::TextureViewDescriptor::default());

    let linear_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("linear-clamp-sampler"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        ..Default::default()
    });

    // 3. Uniform buffer + main scene shader & pipelines.
    let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("scene-uniforms"),
        size: std::mem::size_of::<Uniforms>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    let scene_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("scene-bgl"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D3,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    });

    let scene_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("scene-bg"),
        layout: &scene_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&lut_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(&overlay_view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::Sampler(&linear_sampler),
            },
        ],
    });

    let scene_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("scene-pl"),
        bind_group_layouts: &[Some(&scene_bgl)],
        immediate_size: 0,
    });

    let scene_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("spike-b-scene-wgsl"),
        source: wgpu::ShaderSource::Wgsl(SHADER_WGSL.into()),
    });

    let make_scene_pipeline = |label: &str, vs: &str, fs: &str, blend: Option<wgpu::BlendState>| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(&scene_pl),
            vertex: wgpu::VertexState {
                module: &scene_shader,
                entry_point: Some(vs),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &scene_shader,
                entry_point: Some(fs),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        })
    };

    let bg_pipeline = make_scene_pipeline("bg-pipeline", "vs_fullscreen", "fs_bg", None);
    let quad_pipeline = make_scene_pipeline("quad-3d-lut-pipeline", "vs_quad", "fs_quad", None);
    let overlay_pipeline = make_scene_pipeline(
        "resvg-overlay-pipeline",
        "vs_fullscreen",
        "fs_overlay",
        Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
    );

    // 4. Intermediate 1280x720 RGBA render target.
    let color_target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("scene-rgba-target"),
        size: wgpu::Extent3d {
            width: WGPU_WIDTH,
            height: WGPU_HEIGHT,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let color_view = color_target.create_view(&wgpu::TextureViewDescriptor::default());

    // 5. Zero-copy IOSurface-backed NV12 CVPixelBuffer wrapped directly as wgpu Metal textures.
    let pixel_buffer =
        create_iosurface_nv12_pixel_buffer(WGPU_WIDTH as usize, WGPU_HEIGHT as usize);
    let mtl_device = unsafe {
        device
            .as_hal::<wgpu::hal::api::Metal>()
            .expect("Metal HAL device")
            .raw_device()
            .clone()
    };
    let y_tex = wrap_iosurface_plane_in_wgpu(
        &device,
        &mtl_device,
        &pixel_buffer,
        0,
        WGPU_WIDTH,
        WGPU_HEIGHT,
        MTLPixelFormat::R8Unorm,
        wgpu::TextureFormat::R8Unorm,
        "iosurface-nv12-y",
    );
    let cbcr_tex = wrap_iosurface_plane_in_wgpu(
        &device,
        &mtl_device,
        &pixel_buffer,
        1,
        WGPU_WIDTH / 2,
        WGPU_HEIGHT / 2,
        MTLPixelFormat::RG8Unorm,
        wgpu::TextureFormat::Rg8Unorm,
        "iosurface-nv12-cbcr",
    );
    let y_view = y_tex.create_view(&wgpu::TextureViewDescriptor::default());
    let cbcr_view = cbcr_tex.create_view(&wgpu::TextureViewDescriptor::default());

    let nv12_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("nv12-bgl"),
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
    let nv12_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("nv12-bg"),
        layout: &nv12_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&color_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&linear_sampler),
            },
        ],
    });
    let nv12_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("nv12-pl"),
        bind_group_layouts: &[Some(&nv12_bgl)],
        immediate_size: 0,
    });
    let nv12_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("nv12-convert-wgsl"),
        source: wgpu::ShaderSource::Wgsl(NV12_CONVERT_WGSL.into()),
    });

    let make_nv12_pipeline = |label: &str, fs: &str, format: wgpu::TextureFormat| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(&nv12_pl),
            vertex: wgpu::VertexState {
                module: &nv12_shader,
                entry_point: Some("vs_fullscreen"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &nv12_shader,
                entry_point: Some(fs),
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

    let nv12_y_pipeline =
        make_nv12_pipeline("nv12-y-pipeline", "fs_y", wgpu::TextureFormat::R8Unorm);
    let nv12_cbcr_pipeline = make_nv12_pipeline(
        "nv12-cbcr-pipeline",
        "fs_cbcr",
        wgpu::TextureFormat::Rg8Unorm,
    );

    let encode_and_submit = |frame_idx: u32, encode_nv12: bool| {
        let frac = frame_idx as f32 / (BENCH_FRAMES.saturating_sub(1).max(1)) as f32;
        let yaw = -0.34 + frac * 0.12; // Hero perspective angle on final frame (~ -12.6 deg yaw)
        let pitch = 0.14 - frac * 0.04; // (~ +5.7 deg pitch)
        let uniforms = Uniforms {
            mvp: build_mvp(yaw, pitch),
            params: [0.6 + frac * 1.1, WGPU_WIDTH as f32, WGPU_HEIGHT as f32, 1.0],
        };
        queue.write_buffer(&uniform_buf, 0, uniforms_as_bytes(&uniforms));

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("spike-b-frame-encoder"),
        });

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("scene-3d-lut-overlay-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &color_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &scene_bg, &[]);
            pass.set_pipeline(&bg_pipeline);
            pass.draw(0..3, 0..1);
            pass.set_pipeline(&quad_pipeline);
            pass.draw(0..6, 0..1);
            pass.set_pipeline(&overlay_pipeline);
            pass.draw(0..3, 0..1);
        }

        if encode_nv12 {
            {
                let mut pass_y = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("zero-copy-nv12-y-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &y_view,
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
                pass_y.set_bind_group(0, &nv12_bg, &[]);
                pass_y.set_pipeline(&nv12_y_pipeline);
                pass_y.draw(0..3, 0..1);
            }
            {
                let mut pass_cbcr = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("zero-copy-nv12-cbcr-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &cbcr_view,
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
                pass_cbcr.set_bind_group(0, &nv12_bg, &[]);
                pass_cbcr.set_pipeline(&nv12_cbcr_pipeline);
                pass_cbcr.draw(0..3, 0..1);
            }
        }

        queue.submit(Some(encoder.finish()));
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("wgpu poll complete");
    };

    // Warmup frames so Metal pipeline compilation is excluded from measurements.
    for i in 0..BENCH_WARMUP_FRAMES {
        encode_and_submit(i, true);
    }

    // Measure 30 frames of RGB 3D + 3D LUT + resvg overlay only.
    let rgb_start = Instant::now();
    for i in 0..BENCH_FRAMES {
        encode_and_submit(i, false);
    }
    let rgb_avg_ms = rgb_start.elapsed().as_secs_f64() * 1000.0 / BENCH_FRAMES as f64;

    // Measure 30 frames including zero-copy GPU RGB->NV12 IOSurface encode.
    let mut full_samples_ms = Vec::with_capacity(BENCH_FRAMES as usize);
    for i in 0..BENCH_FRAMES {
        let t0 = Instant::now();
        encode_and_submit(i, true);
        full_samples_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    let full_avg_ms = full_samples_ms.iter().sum::<f64>() / full_samples_ms.len() as f64;
    let full_min_ms = full_samples_ms
        .iter()
        .copied()
        .fold(f64::INFINITY, f64::min);
    let full_max_ms = full_samples_ms
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);

    // Read back final 1280x720 RGBA frame for Proof 1 PNG verification.
    let bytes_per_pixel = 4u32;
    let unpadded_bpr = WGPU_WIDTH * bytes_per_pixel;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let padded_bpr = unpadded_bpr.div_ceil(align) * align;
    let readback_size = (padded_bpr * WGPU_HEIGHT) as u64;

    let readback_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("spike-b-readback"),
        size: readback_size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut copy_encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("spike-b-copy-readback"),
    });
    copy_encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &color_target,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback_buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_bpr),
                rows_per_image: Some(WGPU_HEIGHT),
            },
        },
        wgpu::Extent3d {
            width: WGPU_WIDTH,
            height: WGPU_HEIGHT,
            depth_or_array_layers: 1,
        },
    );
    queue.submit(Some(copy_encoder.finish()));

    let slice = readback_buf.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        tx.send(res).ok();
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("wgpu readback poll");
    rx.recv()
        .expect("map callback")
        .expect("map readback buffer");

    let mapped = slice.get_mapped_range().expect("get mapped range");
    let mut rgba = Vec::with_capacity((WGPU_WIDTH * WGPU_HEIGHT * 4) as usize);
    for row in 0..WGPU_HEIGHT as usize {
        let start = row * padded_bpr as usize;
        let end = start + unpadded_bpr as usize;
        rgba.extend_from_slice(&mapped[start..end]);
    }
    drop(mapped);
    readback_buf.unmap();

    save_rgba_png(
        &proof_png_path(WGPU_PNG_NAME),
        WGPU_WIDTH,
        WGPU_HEIGHT,
        &rgba,
    );

    // Drop wgpu HAL wrappers explicitly after GPU work is synced; CVPixelBuffer retains its IOSurface.
    drop(y_view);
    drop(cbcr_view);
    drop(y_tex);
    drop(cbcr_tex);

    WgpuProofResult {
        pixel_buffer,
        adapter_name,
        rgb_avg_ms,
        full_avg_ms,
        full_min_ms,
        full_max_ms,
    }
}

struct SpikeStageView {
    pixel_buffer: CFRetained<CVPixelBuffer>,
    metric_label: String,
}

impl SpikeStageView {
    fn timeline_row(
        label: &'static str,
        clip_title: &'static str,
        clip_left_px: f32,
        clip_width_px: f32,
        clip_bg: u32,
        clip_fg: u32,
    ) -> impl IntoElement {
        div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(18.0))
            .gap(px(10.0))
            .child(
                div()
                    .w(px(104.0))
                    .text_size(px(11.0))
                    .text_color(rgb(0xa1a1aa))
                    .child(label),
            )
            .child(
                div()
                    .flex_1()
                    .h(px(18.0))
                    .bg(rgb(0x18181b))
                    .rounded(px(4.0))
                    .relative()
                    .overflow_hidden()
                    .child(
                        div()
                            .absolute()
                            .top(px(1.0))
                            .left(px(clip_left_px))
                            .w(px(clip_width_px))
                            .h(px(16.0))
                            .bg(rgb(clip_bg))
                            .text_color(rgb(clip_fg))
                            .rounded(px(3.0))
                            .px(px(6.0))
                            .flex()
                            .items_center()
                            .text_size(px(10.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(clip_title),
                    ),
            )
    }
}

impl Render for SpikeStageView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(0x0a0a0a))
            .text_color(rgb(0xf4f4f5))
            // 52px topbar
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .h(px(52.0))
                    .px(px(16.0))
                    .bg(rgb(0x111111))
                    .border_b_1()
                    .border_color(rgb(0x242424))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.0))
                            .child(div().size(px(14.0)).rounded(px(3.0)).bg(rgb(0xf7d417)))
                            .child(
                                div()
                                    .text_size(px(15.0))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(rgb(0xffffff))
                                    .child("kino"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(rgb(0x71717a))
                                    .child("/  Phase 0 Spike B: Zero-Copy Metal Surface"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .h(px(28.0))
                                    .px(px(10.0))
                                    .rounded(px(6.0))
                                    .bg(rgb(0x18181b))
                                    .border_1()
                                    .border_color(rgb(0x27272a))
                                    .flex()
                                    .items_center()
                                    .text_size(px(11.0))
                                    .text_color(rgb(0xd4d4d8))
                                    .child(self.metric_label.clone()),
                            )
                            .child(
                                div()
                                    .h(px(34.0))
                                    .px(px(14.0))
                                    .rounded(px(8.0))
                                    .bg(rgb(0xf7d417))
                                    .text_color(rgb(0x121212))
                                    .flex()
                                    .items_center()
                                    .text_size(px(12.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child("Export MP4"),
                            ),
                    ),
            )
            // Center stage containing the live zero-copy NV12 IOSurface CVPixelBuffer via GPUI surface()
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(20.0))
                    .child(
                        div()
                            .w(px(960.0))
                            .h(px(540.0))
                            .bg(rgb(0x121212))
                            .border_1()
                            .border_color(rgb(0x262626))
                            .rounded(px(10.0))
                            .overflow_hidden()
                            .child(
                                surface(self.pixel_buffer.clone())
                                    .size_full()
                                    .object_fit(ObjectFit::Contain),
                            ),
                    ),
            )
            // Bottom timeline panel with 18px rows
            .child(
                div()
                    .flex()
                    .flex_col()
                    .bg(rgb(0x111111))
                    .border_t_1()
                    .border_color(rgb(0x242424))
                    .px(px(16.0))
                    .py(px(12.0))
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(0xf7d417))
                                    .child("00:00:01:00 / 00:00:05:00"),
                            )
                            .child(div().text_size(px(11.0)).text_color(rgb(0x71717a)).child(
                                "30 fps  |  IOSurface NV12 -> GPUI surface()  |  Headless Metal",
                            )),
                    )
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(Self::timeline_row(
                                "3D Stage",
                                "Perspective Quad + 3D LUT",
                                24.0,
                                560.0,
                                0xf7d417,
                                0x121212,
                            ))
                            .child(Self::timeline_row(
                                "Vector HUD",
                                "resvg 0.49 Viewfinder Overlay",
                                80.0,
                                620.0,
                                0x2dd4bf,
                                0x121212,
                            ))
                            .child(Self::timeline_row(
                                "Color Grade",
                                "17x17x17 Film 3D LUT",
                                0.0,
                                840.0,
                                0xf59e0b,
                                0x121212,
                            ))
                            .child(Self::timeline_row(
                                "Audio Bed",
                                "Studio Pulse 120 BPM",
                                0.0,
                                780.0,
                                0x3f3f46,
                                0xf4f4f5,
                            ))
                            // Playhead vertical indicator aligned over track lanes
                            .child(
                                div()
                                    .absolute()
                                    .top(px(-2.0))
                                    .bottom(px(-2.0))
                                    .left(px(364.0))
                                    .w(px(2.0))
                                    .bg(rgb(0xf7d417)),
                            ),
                    ),
            )
    }
}

fn run_gpui_headless_proof(proof1: &WgpuProofResult) -> (u32, u32, f64) {
    let t0 = Instant::now();
    let text_system = gpui_platform::current_platform(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), || {
        gpui_platform::current_headless_renderer()
    });

    let pixel_buffer = proof1.pixel_buffer.clone();
    let metric_label = format!(
        "1280x720 | {:.2} ms/frame | Metal Zero-Copy",
        proof1.full_avg_ms
    );

    let window = cx
        .open_window(size(px(1280.0), px(800.0)), move |_, cx: &mut App| {
            cx.new(|_| SpikeStageView {
                pixel_buffer,
                metric_label,
            })
        })
        .expect("open headless GPUI window");

    cx.update_window(window.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .expect("draw headless GPUI scene");

    let image = cx
        .capture_screenshot(window.into())
        .expect("capture focus-free Metal screenshot");
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let (w, h) = (image.width(), image.height());
    save_rgba_png(&proof_png_path(GPUI_PNG_NAME), w, h, image.as_raw());
    (w, h, elapsed_ms)
}

fn main() {
    println!("=== Phase 0 Spike B: wgpu 31 Metal -> IOSurface NV12 -> GPUI 0.3.0 Headless ===");
    let proof1 = run_wgpu_proof();
    println!(
        "Proof 1 (wgpu 31 Metal): adapter=\"{}\" | 1280x720 | {} frames",
        proof1.adapter_name, BENCH_FRAMES
    );
    println!(
        "  RGB only (3D perspective + 17^3 3D LUT + resvg 0.49 overlay): avg={:.3} ms/frame",
        proof1.rgb_avg_ms
    );
    println!(
        "  Full pipeline (+ zero-copy IOSurface NV12 GPU encode):        avg={:.3} ms/frame (min={:.3}, max={:.3})",
        proof1.full_avg_ms, proof1.full_min_ms, proof1.full_max_ms
    );
    println!("  Saved Proof 1 PNG: {}", proof_png_path(WGPU_PNG_NAME));

    let (gpui_w, gpui_h, gpui_ms) = run_gpui_headless_proof(&proof1);
    println!(
        "Proof 2 (GPUI 0.3.0 HeadlessAppContext + MetalHeadlessRenderer): {}x{} in {:.2} ms (zero NSWindow, zero focus steal, zero Screen Recording permission)",
        gpui_w, gpui_h, gpui_ms
    );
    println!("  Saved Proof 2 PNG: {}", proof_png_path(GPUI_PNG_NAME));
}
