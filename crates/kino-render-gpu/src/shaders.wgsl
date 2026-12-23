// Unified wgpu 31 Metal/cross-platform WGSL shaders for kino-render-gpu.
// Covers: background + letterbox, 4x4 perspective layer quad + reveal + full CSS/Porter-Duff blends,
// separable Gaussian blur, Liquid Glass backdrop refraction/dispersion/specular, mask compositing,
// unified 68-effect + 7-preset GPU uber-shader, single-pass 3D LUT, scene finish + dithering,
// and multi-sample shutter motion blur accumulation.

// ============================================================================
// Common vertex shaders
// ============================================================================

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

// ============================================================================
// Color-space transforms & AgX filmic tone-mapping
// ============================================================================

fn srgb_to_linear_ch(c: f32) -> f32 {
    let x = max(c, 0.0);
    if (x <= 0.04045) {
        return x / 12.92;
    }
    return pow((x + 0.055) / 1.055, 2.4);
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        srgb_to_linear_ch(c.r),
        srgb_to_linear_ch(c.g),
        srgb_to_linear_ch(c.b),
    );
}

fn linear_to_srgb_ch(c: f32) -> f32 {
    let x = clamp(c, 0.0, 1.0);
    if (x <= 0.0031308) {
        return x * 12.92;
    }
    return 1.055 * pow(x, 1.0 / 2.4) - 0.055;
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        linear_to_srgb_ch(c.r),
        linear_to_srgb_ch(c.g),
        linear_to_srgb_ch(c.b),
    );
}

fn agx_default_contrast_approx(x: vec3<f32>) -> vec3<f32> {
    let x2 = x * x;
    let x4 = x2 * x2;
    return 15.5 * x4 * x2
        - 40.14 * x4 * x
        + 31.96 * x4
        - 6.868 * x2 * x
        + 0.4298 * x2
        + 0.1191 * x
        - 0.00232;
}

/// AgX filmic display transform: maps linear-light HDR RGB to display-encoded sRGB [0, 1]
/// with natural highlight desaturation and zero hue skew.
fn agx_tonemap(val: vec3<f32>) -> vec3<f32> {
    let agx_mat = mat3x3<f32>(
        vec3<f32>(0.842479062253094, 0.0423282422610123, 0.0423756549057051),
        vec3<f32>(0.0784335999999992, 0.878468636469772, 0.0784336),
        vec3<f32>(0.0792237451477643, 0.0791661274605434, 0.879142973793104),
    );
    let agx_mat_inv = mat3x3<f32>(
        vec3<f32>(1.19687900512017, -0.0528968517574562, -0.0529716355144438),
        vec3<f32>(-0.0980208811401368, 1.15190312990417, -0.0980434501171241),
        vec3<f32>(-0.0990297440797205, -0.0989611768448433, 1.15107367264116),
    );
    let min_ev: f32 = -12.47393;
    let max_ev: f32 = 4.026069;
    var v = max(val, vec3<f32>(1e-10));
    v = agx_mat * v;
    v = clamp(log2(v), vec3<f32>(min_ev), vec3<f32>(max_ev));
    v = (v - vec3<f32>(min_ev)) / (max_ev - min_ev);
    v = agx_default_contrast_approx(v);
    v = agx_mat_inv * v;
    return clamp(v, vec3<f32>(0.0), vec3<f32>(1.0));
}

// ============================================================================
// 1. Background & letterbox pass
// ============================================================================

struct BgUniforms {
    color0: vec4<f32>,
    color1: vec4<f32>,
    color2: vec4<f32>,
    /// x = kind (0=solid, 1=linear, 2=radial), y = angle_rad, z = stop_count (2 or 3), w = mid_offset
    grad: vec4<f32>,
    /// x = width, y = height, z = unused, w = is_linear_hdr (0 or 1)
    viewport: vec4<f32>,
};

@group(0) @binding(0) var<uniform> bg_u: BgUniforms;

@fragment
fn fs_bg(in: FsTriOut) -> @location(0) vec4<f32> {
    let is_hdr = bg_u.viewport.w > 0.5;
    let c0 = select(bg_u.color0, vec4<f32>(srgb_to_linear(bg_u.color0.rgb), bg_u.color0.a), is_hdr);
    let c1 = select(bg_u.color1, vec4<f32>(srgb_to_linear(bg_u.color1.rgb), bg_u.color1.a), is_hdr);
    let c2 = select(bg_u.color2, vec4<f32>(srgb_to_linear(bg_u.color2.rgb), bg_u.color2.a), is_hdr);
    var col = c0;
    let kind = i32(round(bg_u.grad.x));
    if (kind == 1) {
        let dir = vec2<f32>(cos(bg_u.grad.y), sin(bg_u.grad.y));
        let p = in.uv - vec2<f32>(0.5, 0.5);
        let t = clamp(dot(p, dir) + 0.5, 0.0, 1.0);
        if (bg_u.grad.z > 2.5) {
            let mid = clamp(bg_u.grad.w, 0.01, 0.99);
            if (t <= mid) {
                col = mix(c0, c1, t / mid);
            } else {
                col = mix(c1, c2, (t - mid) / (1.0 - mid));
            }
        } else {
            col = mix(c0, c1, t);
        }
    } else if (kind == 2) {
        let d = clamp(length((in.uv - vec2<f32>(0.5, 0.5)) * 2.0), 0.0, 1.0);
        if (bg_u.grad.z > 2.5) {
            let mid = clamp(bg_u.grad.w, 0.01, 0.99);
            if (d <= mid) {
                col = mix(c0, c1, d / mid);
            } else {
                col = mix(c1, c2, (d - mid) / (1.0 - mid));
            }
        } else {
            col = mix(c0, c1, d);
        }
    }
    return vec4<f32>(col.rgb * col.a, col.a);
}

// ============================================================================
// 2. Layer quad compositor with 4x4 perspective tilt + reveal + CSS/Porter-Duff blend
// ============================================================================

struct LayerUniforms {
    mvp: mat4x4<f32>,
    /// x = opacity, y = blend_mode_id,
    /// z = reveal_mode (0=none, 1=legacy-linear, 2=legacy-radial, 3=linear, 4=radial, 5=iris, 6=clock, 7=diamond, 8=barn),
    /// w = reveal_progress
    params0: vec4<f32>,
    /// x = reveal_angle_rad, y = reveal_softness_or_feather, z = reveal_invert, w = premultiplied_src (1 or 0)
    params1: vec4<f32>,
    /// x = clip_min_x_ndc, y = clip_min_y_ndc, z = clip_max_x_ndc, w = clip_max_y_ndc (in 0..1 screen uv)
    clip_rect: vec4<f32>,
    /// x = clip_radius_px, y = has_clip (0 or 1), z = viewport_w, w = viewport_h
    clip_params: vec4<f32>,
    /// x = center_x (0..1), y = center_y (0..1), z = aspect (box_w / box_h), w = edge_band (edgeWidth / length)
    reveal_geom: vec4<f32>,
    /// rgb = glowing edgeColor, a = edge alpha (0 when disabled)
    reveal_edge_color: vec4<f32>,
    /// x = decode_srgb_src (0 or 1), y = is_linear_hdr (0 or 1),
    /// zw = empty border of a plain side of a place (parts of its picture), 0 for every other layer
    color_flags: vec4<f32>,
};

@group(0) @binding(0) var<uniform> layer_u: LayerUniforms;
@group(0) @binding(1) var layer_tex: texture_2d<f32>;
@group(0) @binding(2) var backdrop_tex: texture_2d<f32>;
@group(0) @binding(3) var linear_sampler: sampler;

struct QuadOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) screen_uv: vec2<f32>,
};

@vertex
fn vs_layer_quad(@builtin(vertex_index) vid: u32) -> QuadOut {
    var uvs = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(1.0, 0.0),
    );
    let uv = uvs[vid];
    let clip_pos = layer_u.mvp * vec4<f32>(uv.x, uv.y, 0.0, 1.0);
    var out: QuadOut;
    out.pos = clip_pos;
    out.uv = uv;
    let ndc = clip_pos.xy / max(abs(clip_pos.w), 1e-6);
    out.screen_uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    return out;
}

fn lum_rec709(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

fn set_lum(c: vec3<f32>, l: f32) -> vec3<f32> {
    let d = l - lum_rec709(c);
    var r = c + vec3<f32>(d);
    let l2 = lum_rec709(r);
    let n = min(r.r, min(r.g, r.b));
    let x = max(r.r, max(r.g, r.b));
    if (n < 0.0) {
        r = vec3<f32>(l2) + (r - vec3<f32>(l2)) * l2 / max(l2 - n, 1e-5);
    }
    if (x > 1.0) {
        r = vec3<f32>(l2) + (r - vec3<f32>(l2)) * (1.0 - l2) / max(x - l2, 1e-5);
    }
    return clamp(r, vec3<f32>(0.0), vec3<f32>(1.0));
}

fn sat_c(c: vec3<f32>) -> f32 {
    return max(c.r, max(c.g, c.b)) - min(c.r, min(c.g, c.b));
}

fn set_sat(c: vec3<f32>, s: f32) -> vec3<f32> {
    let cur = sat_c(c);
    if (cur <= 1e-5) {
        return vec3<f32>(0.0);
    }
    let mn = min(c.r, min(c.g, c.b));
    return (c - vec3<f32>(mn)) * (s / cur);
}

fn blend_channel_overlay(d: f32, s: f32) -> f32 {
    if (d <= 0.5) {
        return 2.0 * d * s;
    }
    return 1.0 - 2.0 * (1.0 - d) * (1.0 - s);
}

fn blend_channel_dodge(d: f32, s: f32) -> f32 {
    if (d <= 0.0) { return 0.0; }
    if (s >= 1.0) { return 1.0; }
    return min(1.0, d / max(1.0 - s, 1e-5));
}

fn blend_channel_burn(d: f32, s: f32) -> f32 {
    if (d >= 1.0) { return 1.0; }
    if (s <= 0.0) { return 0.0; }
    return 1.0 - min(1.0, (1.0 - d) / max(s, 1e-5));
}

fn blend_channel_soft(d: f32, s: f32) -> f32 {
    if (s <= 0.5) {
        return d - (1.0 - 2.0 * s) * d * (1.0 - d);
    }
    let g = select(sqrt(max(d, 0.0)), ((16.0 * d - 12.0) * d + 4.0) * d, d <= 0.25);
    return d + (2.0 * s - 1.0) * (g - d);
}

fn blend_rgb(mode: i32, dst: vec3<f32>, src: vec3<f32>) -> vec3<f32> {
    switch mode {
        case 1: { return clamp(dst + src, vec3<f32>(0.0), vec3<f32>(1.0)); } // add / plus-lighter
        case 2: { return dst * src; } // multiply
        case 3: { return 1.0 - (1.0 - dst) * (1.0 - src); } // screen
        case 4: {
            return vec3<f32>(
                blend_channel_overlay(dst.r, src.r),
                blend_channel_overlay(dst.g, src.g),
                blend_channel_overlay(dst.b, src.b),
            );
        } // overlay
        case 5: { return min(dst, src); } // darken
        case 6: { return max(dst, src); } // lighten
        case 7: {
            return vec3<f32>(
                blend_channel_dodge(dst.r, src.r),
                blend_channel_dodge(dst.g, src.g),
                blend_channel_dodge(dst.b, src.b),
            );
        } // color-dodge
        case 8: {
            return vec3<f32>(
                blend_channel_burn(dst.r, src.r),
                blend_channel_burn(dst.g, src.g),
                blend_channel_burn(dst.b, src.b),
            );
        } // color-burn
        case 9: {
            return vec3<f32>(
                blend_channel_overlay(src.r, dst.r),
                blend_channel_overlay(src.g, dst.g),
                blend_channel_overlay(src.b, dst.b),
            );
        } // hard-light
        case 10: {
            return vec3<f32>(
                blend_channel_soft(dst.r, src.r),
                blend_channel_soft(dst.g, src.g),
                blend_channel_soft(dst.b, src.b),
            );
        } // soft-light
        case 11: { return abs(dst - src); } // difference
        case 12: { return dst + src - 2.0 * dst * src; } // exclusion
        case 13: { return set_lum(set_sat(src, sat_c(dst)), lum_rec709(dst)); } // hue
        case 14: { return set_lum(set_sat(dst, sat_c(src)), lum_rec709(dst)); } // saturation
        case 15: { return set_lum(src, lum_rec709(dst)); } // color
        case 16: { return set_lum(dst, lum_rec709(src)); } // luminosity
        default: { return src; } // normal
    }
}

/// Returns `vec2(reveal_alpha, edge_band_mix)`.
/// Modes 1 and 2 preserve legacy centered linear/radial reveal output exactly.
/// Modes 3..8 implement general wipes (linear, radial, iris, clock, diamond, barn)
/// with custom center, aspect-accurate geometry, and optional glowing edge band.
fn eval_reveal(uv: vec2<f32>) -> vec2<f32> {
    let mode = i32(round(layer_u.params0.z));
    if (mode == 0) {
        return vec2<f32>(1.0, 0.0);
    }
    let progress = clamp(layer_u.params0.w, 0.0, 1.0);
    if (mode == 1 || mode == 2) {
        let softness = max(layer_u.params1.y, 0.0001);
        var d = 0.0;
        if (mode == 1) {
            let dir = vec2<f32>(cos(layer_u.params1.x), sin(layer_u.params1.x));
            let p = uv - vec2<f32>(0.5, 0.5);
            d = clamp(dot(p, dir) + 0.5, 0.0, 1.0);
        } else {
            d = clamp(length((uv - vec2<f32>(0.5, 0.5)) * 2.0), 0.0, 1.0);
        }
        let edge = progress * (1.0 + softness) - softness * 0.5;
        var a = 1.0 - smoothstep(edge - softness * 0.5, edge + softness * 0.5, d);
        if (layer_u.params1.z > 0.5) {
            a = 1.0 - a;
        }
        return vec2<f32>(clamp(a, 0.0, 1.0), 0.0);
    }

    let center = layer_u.reveal_geom.xy;
    let aspect = max(layer_u.reveal_geom.z, 1e-4);
    let sc = vec2<f32>(aspect, 1.0);
    let cp = center * sc;
    let p_sc = uv * sc;
    var d = 0.0;

    if (mode == 3) {
        // General linear wipe at arbitrary angle over aspect-true box corners.
        let dir = vec2<f32>(cos(layer_u.params1.x), sin(layer_u.params1.x));
        let c0 = 0.0;
        let c1 = aspect * dir.x;
        let c2 = dir.y;
        let c3 = aspect * dir.x + dir.y;
        let m0 = min(min(c0, c1), min(c2, c3));
        let m1 = max(max(c0, c1), max(c2, c3));
        let proj = dot(p_sc, dir);
        d = clamp((proj - m0) / max(m1 - m0, 1e-5), 0.0, 1.0);
    } else if (mode == 4) {
        // Elliptical radial wipe from (centerX, centerY) normalized to farthest box corner.
        let k0 = length(vec2<f32>(0.0, 0.0) - center);
        let k1 = length(vec2<f32>(1.0, 0.0) - center);
        let k2 = length(vec2<f32>(0.0, 1.0) - center);
        let k3 = length(vec2<f32>(1.0, 1.0) - center);
        let kmax = max(max(k0, k1), max(k2, k3));
        d = clamp(length(uv - center) / max(kmax, 1e-5), 0.0, 1.0);
    } else if (mode == 5) {
        // Circular iris wipe in pixel-space coordinates.
        let r0 = length(vec2<f32>(0.0, 0.0) - cp);
        let r1 = length(vec2<f32>(aspect, 0.0) - cp);
        let r2 = length(vec2<f32>(0.0, 1.0) - cp);
        let r3 = length(vec2<f32>(aspect, 1.0) - cp);
        let reach = max(max(r0, r1), max(r2, r3));
        d = clamp(length(p_sc - cp) / max(reach, 1e-5), 0.0, 1.0);
    } else if (mode == 6) {
        // Clock angular sweep around (centerX, centerY) starting from angle.
        let delta = p_sc - cp;
        let ang = atan2(delta.y, delta.x);
        let turn = (ang - layer_u.params1.x) / 6.28318530718;
        d = turn - floor(turn);
    } else if (mode == 7) {
        // Diamond L1 wipe from (centerX, centerY) in pixel-space coordinates.
        let l0 = abs(0.0 - cp.x) + abs(0.0 - cp.y);
        let l1 = abs(aspect - cp.x) + abs(0.0 - cp.y);
        let l2 = abs(0.0 - cp.x) + abs(1.0 - cp.y);
        let l3 = abs(aspect - cp.x) + abs(1.0 - cp.y);
        let reach = max(max(l0, l1), max(l2, l3));
        let dp = abs(p_sc - cp);
        d = clamp((dp.x + dp.y) / max(reach, 1e-5), 0.0, 1.0);
    } else {
        // Barn-door symmetric wipe opening outward from center line along angle.
        let dir = vec2<f32>(cos(layer_u.params1.x), sin(layer_u.params1.x));
        let b0 = abs(dot(vec2<f32>(0.0, 0.0) - cp, dir));
        let b1 = abs(dot(vec2<f32>(aspect, 0.0) - cp, dir));
        let b2 = abs(dot(vec2<f32>(0.0, 1.0) - cp, dir));
        let b3 = abs(dot(vec2<f32>(aspect, 1.0) - cp, dir));
        let reach = max(max(b0, b1), max(b2, b3));
        d = clamp(abs(dot(p_sc - cp, dir)) / max(reach, 1e-5), 0.0, 1.0);
    }

    let feather = clamp(layer_u.params1.y, 0.0, 1.0);
    let invert = layer_u.params1.z > 0.5;
    let band = select(clamp(layer_u.reveal_geom.w, 0.0, 1.0), 0.0, invert);
    let eff_prog = select(progress, 1.0 - progress, invert);
    let front = eff_prog * (1.0 + feather + band);
    let picture = select(front, front - band - feather, band > 0.0);
    let f_eps = max(feather, 0.001);
    var a = 1.0 - smoothstep(front - f_eps, front, d);
    if (invert) {
        a = 1.0 - a;
    }
    var band_mix = 0.0;
    if (!invert && band > 0.0001 && layer_u.reveal_edge_color.a > 0.001) {
        band_mix = smoothstep(picture - 0.001, picture + 0.001, d);
    }
    return vec2<f32>(clamp(a, 0.0, 1.0), clamp(band_mix, 0.0, 1.0));
}

fn eval_clip_alpha(screen_uv: vec2<f32>) -> f32 {
    if (layer_u.clip_params.y < 0.5) {
        return 1.0;
    }
    let bmin = layer_u.clip_rect.xy;
    let bmax = layer_u.clip_rect.zw;
    let center = (bmin + bmax) * 0.5;
    let half_sz = max((bmax - bmin) * 0.5, vec2<f32>(1e-5));
    let px = (screen_uv - center) * vec2<f32>(layer_u.clip_params.z, layer_u.clip_params.w);
    let half_px = half_sz * vec2<f32>(layer_u.clip_params.z, layer_u.clip_params.w);
    let r = min(layer_u.clip_params.x, min(half_px.x, half_px.y));
    let q = abs(px) - (half_px - vec2<f32>(r));
    let sdf = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
    return 1.0 - smoothstep(-0.75, 0.75, sdf);
}

@fragment
fn fs_layer_normal(in: QuadOut) -> @location(0) vec4<f32> {
    let border = layer_u.color_flags.zw;
    var at = in.uv;
    var side = 1.0;
    if (border.x > 0.0) {
        let pixel = max(fwidth(in.uv), vec2<f32>(1e-9));
        let d = clamp((0.5 - border - abs(in.uv - 0.5)) / pixel + 1.0, vec2<f32>(0.0), vec2<f32>(1.0));
        side = d.x * d.y;
        let inner = border + 2.0 / vec2<f32>(textureDimensions(layer_tex));
        at = clamp(in.uv, min(inner, vec2<f32>(0.5)), max(1.0 - inner, vec2<f32>(0.5)));
    }
    let raw = textureSampleLevel(layer_tex, linear_sampler, at, 0.0);
    let premul = layer_u.params1.w > 0.5;
    let decode_srgb = layer_u.color_flags.x > 0.5;
    let is_hdr = layer_u.color_flags.y > 0.5;
    let suv = in.pos.xy / max(layer_u.clip_params.zw, vec2<f32>(1.0));
    let rev = eval_reveal(in.uv);
    let mask_a = layer_u.params0.x * rev.x * eval_clip_alpha(suv) * side;
    if (decode_srgb || (rev.y > 0.0001 && layer_u.reveal_edge_color.a > 0.001)) {
        var sc_base = select(raw.rgb, raw.rgb / max(raw.a, 1e-5), premul);
        if (decode_srgb) {
            sc_base = srgb_to_linear(sc_base);
        }
        var sc = sc_base;
        if (rev.y > 0.0001 && layer_u.reveal_edge_color.a > 0.001) {
            let edge_rgb = select(
                layer_u.reveal_edge_color.rgb,
                srgb_to_linear(layer_u.reveal_edge_color.rgb),
                is_hdr,
            );
            sc = mix(sc_base, edge_rgb, rev.y * layer_u.reveal_edge_color.a);
        }
        let out_a = clamp(raw.a * mask_a, 0.0, 1.0);
        return vec4<f32>(sc * out_a, out_a);
    }
    var src = select(vec4<f32>(raw.rgb * raw.a, raw.a), raw, premul);
    src *= mask_a;
    return src;
}

@fragment
fn fs_layer_blend(in: QuadOut) -> @location(0) vec4<f32> {
    let raw = textureSampleLevel(layer_tex, linear_sampler, in.uv, 0.0);
    let premul = layer_u.params1.w > 0.5;
    let decode_srgb = layer_u.color_flags.x > 0.5;
    let is_hdr = layer_u.color_flags.y > 0.5;
    let suv = in.pos.xy / max(layer_u.clip_params.zw, vec2<f32>(1.0));
    let rev = eval_reveal(in.uv);
    let mask_a = layer_u.params0.x * rev.x * eval_clip_alpha(suv);
    let sa = clamp(raw.a * mask_a, 0.0, 1.0);
    var sc = select(raw.rgb, raw.rgb / max(raw.a, 1e-5), premul);
    if (decode_srgb) {
        sc = srgb_to_linear(sc);
    }
    if (rev.y > 0.0001 && layer_u.reveal_edge_color.a > 0.001) {
        let edge_rgb = select(
            layer_u.reveal_edge_color.rgb,
            srgb_to_linear(layer_u.reveal_edge_color.rgb),
            is_hdr,
        );
        sc = mix(sc, edge_rgb, rev.y * layer_u.reveal_edge_color.a);
    }

    let dst_p = textureSampleLevel(backdrop_tex, linear_sampler, clamp(suv, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0);
    let da = clamp(dst_p.a, 0.0, 1.0);
    let dc = dst_p.rgb / max(da, 1e-5);

    let mode = i32(round(layer_u.params0.y));
    // Porter-Duff modes 17..24
    if (mode >= 17) {
        let sp = sc * sa;
        switch mode {
            case 17: { return vec4<f32>(sp * da, sa * da); } // source-in
            case 18: { return vec4<f32>(sp * (1.0 - da), sa * (1.0 - da)); } // source-out
            case 19: { return vec4<f32>(sp * da + dst_p.rgb * (1.0 - sa), da); } // source-atop
            case 20: { return vec4<f32>(dst_p.rgb + sp * (1.0 - da), da + sa * (1.0 - da)); } // destination-over
            case 21: { return vec4<f32>(dst_p.rgb * sa, da * sa); } // destination-in
            case 22: { return vec4<f32>(dst_p.rgb * (1.0 - sa), da * (1.0 - sa)); } // destination-out
            case 23: { return vec4<f32>(dst_p.rgb * sa + sp * (1.0 - da), sa); } // destination-atop
            case 24: { return vec4<f32>(sp * (1.0 - da) + dst_p.rgb * (1.0 - sa), sa + da - 2.0 * sa * da); } // xor
            default: {}
        }
    }

    if (mode == 1) {
        // Additive / plus-lighter in premultiplied space (unclamped HDR headroom in LinearHdr)
        let raw_add = dst_p.rgb + sc * sa;
        let out_rgb = select(
            clamp(raw_add, vec3<f32>(0.0), vec3<f32>(1.0)),
            max(raw_add, vec3<f32>(0.0)),
            is_hdr,
        );
        let out_a = clamp(da + sa, 0.0, 1.0);
        return vec4<f32>(out_rgb, out_a);
    }

    let blended = blend_rgb(mode, dc, sc);
    let out_rgb = (1.0 - da) * sc * sa + (1.0 - sa) * dst_p.rgb + sa * da * blended;
    let out_a = sa + da * (1.0 - sa);
    let final_rgb = select(
        clamp(out_rgb, vec3<f32>(0.0), vec3<f32>(1.0)),
        max(out_rgb, vec3<f32>(0.0)),
        is_hdr,
    );
    return vec4<f32>(final_rgb, clamp(out_a, 0.0, 1.0));
}

// ============================================================================
// 3. Separable Gaussian Blur Pass (horizontal & vertical)
// ============================================================================

struct BlurUniforms {
    /// x = dx, y = dy (1/w, 0) or (0, 1/h), z = sigma_px, w = tap_radius
    params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> blur_u: BlurUniforms;
@group(0) @binding(1) var blur_src: texture_2d<f32>;
@group(0) @binding(2) var blur_sampler: sampler;

@fragment
fn fs_blur(in: FsTriOut) -> @location(0) vec4<f32> {
    let sigma = max(blur_u.params.z, 0.001);
    let radius = clamp(i32(round(blur_u.params.w)), 1, 64);
    let step_uv = blur_u.params.xy;
    let inv_two_sigma2 = 1.0 / (2.0 * sigma * sigma);
    var accum = textureSampleLevel(blur_src, blur_sampler, in.uv, 0.0);
    var weight_sum = 1.0;
    for (var i: i32 = 1; i <= radius; i = i + 1) {
        let fi = f32(i);
        let w = exp(-(fi * fi) * inv_two_sigma2);
        let off = step_uv * fi;
        accum += textureSampleLevel(blur_src, blur_sampler, clamp(in.uv + off, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0) * w;
        accum += textureSampleLevel(blur_src, blur_sampler, clamp(in.uv - off, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0) * w;
        weight_sum += 2.0 * w;
    }
    return accum / weight_sum;
}

// ============================================================================
// 4. Liquid Glass & Backdrop Blur Pass
// ============================================================================

struct GlassUniforms {
    /// x = refraction (0..1), y = depth (0..1), z = dispersion (0..1), w = frost_lift (0..0.2)
    p0: vec4<f32>,
    /// x = light_intensity (0..2), y = light_angle_rad, z = inv_w, w = inv_h
    p1: vec4<f32>,
    /// x = bbox_min_u, y = bbox_min_v, z = bbox_max_u, w = bbox_max_v
    bounds: vec4<f32>,
};

@group(0) @binding(0) var<uniform> glass_u: GlassUniforms;
@group(0) @binding(1) var glass_backdrop: texture_2d<f32>;
@group(0) @binding(2) var glass_silhouette: texture_2d<f32>;
@group(0) @binding(3) var glass_sampler: sampler;

@fragment
fn fs_glass(in: FsTriOut) -> @location(0) vec4<f32> {
    let mask_a = textureSampleLevel(glass_silhouette, glass_sampler, in.uv, 0.0).a;
    let base_bg = textureSampleLevel(glass_backdrop, glass_sampler, in.uv, 0.0);
    if (mask_a <= 0.001) {
        return base_bg;
    }
    // Estimate local bevel normal from silhouette alpha gradient & normalized box edges.
    let eps = vec2<f32>(glass_u.p1.z * 3.0, glass_u.p1.w * 3.0);
    let ax1 = textureSampleLevel(glass_silhouette, glass_sampler, clamp(in.uv + vec2<f32>(eps.x, 0.0), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).a;
    let ax0 = textureSampleLevel(glass_silhouette, glass_sampler, clamp(in.uv - vec2<f32>(eps.x, 0.0), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).a;
    let ay1 = textureSampleLevel(glass_silhouette, glass_sampler, clamp(in.uv + vec2<f32>(0.0, eps.y), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).a;
    let ay0 = textureSampleLevel(glass_silhouette, glass_sampler, clamp(in.uv - vec2<f32>(0.0, eps.y), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).a;
    let grad = vec2<f32>(ax1 - ax0, ay1 - ay0);

    let bsz = max(glass_u.bounds.zw - glass_u.bounds.xy, vec2<f32>(1e-4));
    let local = clamp((in.uv - glass_u.bounds.xy) / bsz, vec2<f32>(0.0), vec2<f32>(1.0));
    let edge_d = min(min(local.x, 1.0 - local.x), min(local.y, 1.0 - local.y));
    let band = max(0.25 * glass_u.p0.y, 0.001);
    let profile = select(0.0, sin(3.14159265 * clamp(edge_d / band, 0.0, 1.0)), edge_d < band);

    let box_n = normalize(local - vec2<f32>(0.5, 0.5) + vec2<f32>(1e-5, 0.0));
    let n = select(box_n, normalize(grad + box_n * 0.25), length(grad) > 0.01);

    let disp_amp = glass_u.p0.x * 0.035 * profile;
    let disp = glass_u.p0.z * 0.18;
    let uv_r = clamp(in.uv - n * disp_amp * (1.0 + disp), vec2<f32>(0.0), vec2<f32>(1.0));
    let uv_g = clamp(in.uv - n * disp_amp, vec2<f32>(0.0), vec2<f32>(1.0));
    let uv_b = clamp(in.uv - n * disp_amp * (1.0 - disp), vec2<f32>(0.0), vec2<f32>(1.0));

    let r = textureSampleLevel(glass_backdrop, glass_sampler, uv_r, 0.0).r;
    let g = textureSampleLevel(glass_backdrop, glass_sampler, uv_g, 0.0).g;
    let b = textureSampleLevel(glass_backdrop, glass_sampler, uv_b, 0.0).b;
    var col = vec3<f32>(r, g, b);

    // Frost lift
    let lift = glass_u.p0.w;
    col = col * (1.0 - lift) + vec3<f32>(lift);

    // Directional specular rim highlight
    let ldir = vec2<f32>(cos(glass_u.p1.y), sin(glass_u.p1.y));
    let facing = max(0.0, dot(-n, ldir));
    let spec = clamp(profile * facing * glass_u.p1.x * glass_u.p0.x * 0.35, 0.0, 0.65);
    col = clamp(col + vec3<f32>(spec), vec3<f32>(0.0), vec3<f32>(1.0));

    return mix(base_bg, vec4<f32>(col, 1.0), mask_a);
}

// ============================================================================
// 5. Mask Compositing Pass (alpha & luminance + invert)
// ============================================================================

struct MaskUniforms {
    /// x = mode (0=alpha, 1=luminance), y = invert (0 or 1), z = unused, w = unused
    params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> mask_u: MaskUniforms;
@group(0) @binding(1) var mask_content: texture_2d<f32>;
@group(0) @binding(2) var mask_tex: texture_2d<f32>;
@group(0) @binding(3) var mask_sampler: sampler;

@fragment
fn fs_mask(in: FsTriOut) -> @location(0) vec4<f32> {
    let content = textureSampleLevel(mask_content, mask_sampler, in.uv, 0.0);
    let m = textureSampleLevel(mask_tex, mask_sampler, in.uv, 0.0);
    let is_luma = mask_u.params.x > 0.5;
    let m_rgb = m.rgb / max(m.a, 1e-5);
    var factor = select(m.a, lum_rec709(m_rgb) * m.a, is_luma);
    if (mask_u.params.y > 0.5) {
        factor = 1.0 - factor;
    }
    return content * clamp(factor, 0.0, 1.0);
}

// ============================================================================
// 6. Unified GPU Effect Uber-Shader (All 68 Catalog Effects + 7 Presets)
// ============================================================================

struct EffectUniforms {
    /// x = effect_op_id, y = mix (0..1), z = time_s, w = progress (0..1)
    header: vec4<f32>,
    /// x = width, y = height, z = seed, w = is_linear_hdr (0 or 1)
    fx_meta: vec4<f32>,
    /// 7 general-purpose parameter vec4s covering all effect families cleanly
    p0: vec4<f32>,
    p1: vec4<f32>,
    p2: vec4<f32>,
    p3: vec4<f32>,
    c0: vec4<f32>,
    c1: vec4<f32>,
    c2: vec4<f32>,
    lut_domain_min: vec4<f32>,
    lut_domain_max: vec4<f32>,
    /// Canvas UV bounds of owning layer: (min_u, min_v, max_u, max_v)
    box_uv: vec4<f32>,
};

@group(0) @binding(0) var<uniform> fx_u: EffectUniforms;
@group(0) @binding(1) var fx_src: texture_2d<f32>;
@group(0) @binding(2) var fx_aux: texture_2d<f32>;     // curves 256x1 / blurred glow / field / echo
@group(0) @binding(3) var fx_lut3d: texture_3d<f32>;   // 3D LUT texture
@group(0) @binding(4) var fx_sampler: sampler;

fn hash21(p: vec2<f32>) -> f32 {
    var p3 = fract(vec3<f32>(p.x, p.y, p.x) * 0.1031);
    p3 += dot(p3, p3.yzx + vec3<f32>(33.33));
    return fract((p3.x + p3.y) * p3.z);
}

fn value_noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = hash21(i);
    let b = hash21(i + vec2<f32>(1.0, 0.0));
    let c = hash21(i + vec2<f32>(0.0, 1.0));
    let d = hash21(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

fn fbm(p_in: vec2<f32>, octaves: i32) -> f32 {
    var p = p_in;
    var val = 0.0;
    var amp = 0.5;
    let oct = clamp(octaves, 1, 8);
    for (var i: i32 = 0; i < oct; i = i + 1) {
        val += amp * value_noise(p);
        p = p * 2.03 + vec2<f32>(17.13, 31.71);
        amp *= 0.5;
    }
    return val;
}

fn rgb_to_hsl_fx(c: vec3<f32>) -> vec3<f32> {
    let mx = max(c.r, max(c.g, c.b));
    let mn = min(c.r, min(c.g, c.b));
    let l = (mx + mn) * 0.5;
    let d = mx - mn;
    if (d <= 1e-5) {
        return vec3<f32>(0.0, 0.0, l);
    }
    let s = d / max(1.0 - abs(2.0 * l - 1.0), 1e-5);
    var h = 0.0;
    if (mx == c.r) {
        h = ((c.g - c.b) / d) % 6.0;
    } else if (mx == c.g) {
        h = (c.b - c.r) / d + 2.0;
    } else {
        h = (c.r - c.g) / d + 4.0;
    }
    h = fract(h / 6.0);
    return vec3<f32>(h, s, l);
}

fn hsl_to_rgb_fx(hsl: vec3<f32>) -> vec3<f32> {
    let h = fract(hsl.x) * 6.0;
    let s = clamp(hsl.y, 0.0, 1.0);
    let l = clamp(hsl.z, 0.0, 1.0);
    let c = (1.0 - abs(2.0 * l - 1.0)) * s;
    let x = c * (1.0 - abs((h % 2.0) - 1.0));
    var rgb = vec3<f32>(0.0);
    if (h < 1.0) { rgb = vec3<f32>(c, x, 0.0); }
    else if (h < 2.0) { rgb = vec3<f32>(x, c, 0.0); }
    else if (h < 3.0) { rgb = vec3<f32>(0.0, c, x); }
    else if (h < 4.0) { rgb = vec3<f32>(0.0, x, c); }
    else if (h < 5.0) { rgb = vec3<f32>(x, 0.0, c); }
    else { rgb = vec3<f32>(c, 0.0, x); }
    return clamp(rgb + vec3<f32>(l - c * 0.5), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn sample_clamped(uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(fx_src, fx_sampler, clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0);
}

fn sample_bounds(uv: vec2<f32>) -> vec4<f32> {
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
        return vec4<f32>(0.0);
    }
    return textureSampleLevel(fx_src, fx_sampler, uv, 0.0);
}

fn bayer4(px: vec2<f32>) -> f32 {
    let x = i32(floor(px.x)) & 3;
    let y = i32(floor(px.y)) & 3;
    let idx = y * 4 + x;
    var m = array<f32, 16>(
        0.0,  8.0,  2.0, 10.0,
       12.0,  4.0, 14.0,  6.0,
        3.0, 11.0,  1.0,  9.0,
       15.0,  7.0, 13.0,  5.0,
    );
    return (m[idx] + 0.5) / 16.0;
}

/// Multi-scale silver-halide organic film grain:
/// - Midtone-peaked luminance response (bell curve with strong shadow & highlight rolloff)
/// - Multi-scale organic emulsion clumping (fine + medium + coarse value noise)
/// - Optional subtle dye-cloud chroma variation at lower spatial frequency
fn eval_organic_grain(
    px: vec2<f32>,
    luma_display: f32,
    step_t: f32,
    amount: f32,
    size_px: f32,
    seed: f32,
    chroma_ratio: f32,
) -> vec3<f32> {
    let l = clamp(luma_display, 0.0, 1.0);
    // Silver-halide density response: peaks across display midtones (l ~ 0.35..0.55) and rolls
    // off cleanly in deep shadows (unexposed grains) and bright highlights (saturated emulsion).
    let shadow_roll = smoothstep(0.02, 0.34, l);
    let hi_roll = 1.0 - smoothstep(0.55, 0.88, l);
    let luma_weight = 0.08 + 0.92 * pow(clamp(shadow_roll * hi_roll, 0.0, 1.0), 1.1);

    let sz = max(size_px, 0.65);
    let t_off_a = vec2<f32>(step_t * 17.31 + seed * 3.17, step_t * 11.73 + seed * 5.41);
    let t_off_b = vec2<f32>(step_t * 29.13 + seed * 7.89, step_t * 23.47 + seed * 1.93);
    let t_off_c = vec2<f32>(step_t * 43.29 + seed * 11.3, step_t * 37.61 + seed * 2.71);

    // Triangular/Gaussian-like fine grain from two independent hashes
    let cell = floor(px / sz);
    let fine = (hash21(cell + t_off_a) + hash21(cell + t_off_b) - 1.0);
    // Organic clumped medium & coarse silver-halide grain
    let med = value_noise(px / (sz * 2.2) + t_off_a * 0.37) * 2.0 - 1.0;
    let coarse = value_noise(px / (sz * 4.7) + t_off_c * 0.23) * 2.0 - 1.0;

    let mono = fine * 0.56 + med * 0.31 + coarse * 0.13;
    var gvec = vec3<f32>(mono);

    if (chroma_ratio > 0.001) {
        let c_pos = px / (sz * 2.6);
        let cr = value_noise(c_pos + t_off_b * 0.41 + vec2<f32>(19.3, 7.1)) * 2.0 - 1.0;
        let cg = value_noise(c_pos + t_off_c * 0.53 + vec2<f32>(41.7, 29.3)) * 2.0 - 1.0;
        let cb = value_noise(c_pos + t_off_a * 0.67 + vec2<f32>(73.1, 53.9)) * 2.0 - 1.0;
        let c_raw = vec3<f32>(cr, cg, cb);
        let c_bal = c_raw - vec3<f32>(lum_rec709(c_raw));
        gvec = vec3<f32>(mono) + c_bal * chroma_ratio;
    }

    return gvec * amount * luma_weight;
}

/// 8-band piecewise-smooth HSL selective adjustment curve (partition of unity around the wheel).
/// Band centers (deg): Red 0, Orange 30, Yellow 60, Green 120, Aqua 180, Blue 240, Purple 275, Magenta 320.
fn eval_hsl_8band(
    h_deg: f32,
    v03: vec4<f32>,
    v47: vec4<f32>,
) -> f32 {
    var centers = array<f32, 9>(0.0, 30.0, 60.0, 120.0, 180.0, 240.0, 275.0, 320.0, 360.0);
    var vals = array<f32, 9>(
        v03.x, v03.y, v03.z, v03.w,
        v47.x, v47.y, v47.z, v47.w,
        v03.x,
    );
    let h = clamp(h_deg, 0.0, 360.0);
    for (var i: i32 = 0; i < 8; i = i + 1) {
        if (h >= centers[i] && h <= centers[i + 1]) {
            let span = max(centers[i + 1] - centers[i], 1.0);
            let t = clamp((h - centers[i]) / span, 0.0, 1.0);
            let w = t * t * (3.0 - 2.0 * t);
            return mix(vals[i], vals[i + 1], w);
        }
    }
    return v03.x;
}

fn dist_to_segment(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let ab = b - a;
    let denom = max(dot(ab, ab), 1e-6);
    let t = clamp(dot(p - a, ab) / denom, 0.0, 1.0);
    return length(p - (a + ab * t));
}

fn sd_aperture_ngon(p: vec2<f32>, r: f32, blades: f32) -> f32 {
    let an = 3.14159265 / max(blades, 3.0);
    let ang = atan2(p.y, p.x);
    let bn = (ang % (2.0 * an) + 2.0 * an) % (2.0 * an) - an;
    return length(p) * cos(bn) / cos(an) - r;
}

/// How much of a pixel a recolor leaves alone: kept = (hue 0..1, reach in degrees, amount, 0).
fn keep_share(rgb: vec3<f32>, kept: vec4<f32>) -> f32 {
    let hsl = rgb_to_hsl_fx(rgb);
    var dh = abs(hsl.x - kept.x) * 360.0;
    dh = min(dh, 360.0 - dh);
    let near = 1.0 - smoothstep(kept.y, kept.y + 15.0, dh);
    return near * smoothstep(0.05, 0.2, hsl.y) * kept.z;
}

@fragment
fn fs_effect_uber(in: FsTriOut) -> @location(0) vec4<f32> {
    let op = i32(round(fx_u.header.x));
    let mix_amt = clamp(fx_u.header.y, 0.0, 1.0);
    let t = fx_u.header.z;
    let prog = fx_u.header.w;
    let sz = max(fx_u.fx_meta.xy, vec2<f32>(1.0));
    let inv_sz = 1.0 / sz;
    let seed = fx_u.fx_meta.z;
    let is_hdr = fx_u.fx_meta.w > 0.5;

    let orig = textureSampleLevel(fx_src, fx_sampler, in.uv, 0.0);
    let orig_a = orig.a;
    let orig_rgb = orig.rgb / max(orig_a, 1e-5);
    var out = orig;

    switch op {
        // ---- DISTORTION (1..15) ----
        case 1: {
            // Optical Brown-Conrady radial lens distortion (bulge / barrel / lens-distortion):
            // p0 = (k1, k2, chromatic_dispersion, zoom)
            let p = in.uv - vec2<f32>(0.5, 0.5);
            let aspect = sz.x / max(sz.y, 1.0);
            let pa = vec2<f32>(p.x * aspect, p.y);
            let r2 = dot(pa, pa);
            let k1 = fx_u.p0.x * 0.45;
            let k2 = fx_u.p0.y * 0.25;
            let disp = fx_u.p0.z;
            let zoom = max(fx_u.p0.w, 0.25);
            let scale_g = (1.0 + k1 * r2 + k2 * r2 * r2) / zoom;
            if (abs(disp) > 0.0001) {
                let scale_r = scale_g * (1.0 + disp * r2);
                let scale_b = scale_g * (1.0 - disp * r2);
                let sr = sample_bounds(vec2<f32>(0.5, 0.5) + p * scale_r);
                let sg = sample_bounds(vec2<f32>(0.5, 0.5) + p * scale_g);
                let sb = sample_bounds(vec2<f32>(0.5, 0.5) + p * scale_b);
                out = vec4<f32>(sr.r, sg.g, sb.b, max(sr.a, max(sg.a, sb.a)));
            } else {
                let nuv = vec2<f32>(0.5, 0.5) + p * scale_g;
                out = sample_bounds(nuv);
            }
        }
        case 2: {
            // displacement: p0.x=amp_px, p0.y=offset, p0.z=repeat, p0.w=dir(0=h,1=v,2=both)
            let amp = fx_u.p0.x * inv_sz;
            let wave_x = sin((in.uv.y * fx_u.p0.z + fx_u.p0.y) * 6.2831853);
            let wave_y = cos((in.uv.x * fx_u.p0.z + fx_u.p0.y) * 6.2831853);
            let dir = i32(round(fx_u.p0.w));
            var delta = vec2<f32>(0.0);
            if (dir == 0) { delta.x = wave_x * amp.x; }
            else if (dir == 1) { delta.y = wave_y * amp.y; }
            else { delta = vec2<f32>(wave_x * amp.x, wave_y * amp.y); }
            out = sample_clamped(in.uv + delta);
        }
        case 3: {
            // fluid-warp & noise-warp: p0.x=amp_px, p0.y=noise_scale, p0.z=octaves, p0.w=speed
            let sc = fx_u.p0.y * 4.0;
            let shift = vec2<f32>(t * fx_u.p0.w, t * fx_u.p0.w * 0.73) + vec2<f32>(seed * 0.013, seed * 0.029);
            let oct = i32(round(fx_u.p0.z));
            let nx = fbm(in.uv * sc + shift, oct) * 2.0 - 1.0;
            let ny = fbm(in.uv * sc + shift + vec2<f32>(5.2, 1.3), oct) * 2.0 - 1.0;
            let delta = vec2<f32>(nx, ny) * fx_u.p0.x * inv_sz;
            out = sample_clamped(in.uv + delta);
        }
        case 4: {
            // fluted-glass: p0.x=columns, p0.y=strength, p0.z=glowStrength, p0.w=glowWidth
            let cols = max(fx_u.p0.x, 1.0);
            let cell = fract(in.uv.x * cols);
            let refract_x = (cell - 0.5) * fx_u.p0.y / cols;
            var s = sample_clamped(vec2<f32>(in.uv.x - refract_x, in.uv.y));
            let ridge = exp(-pow((cell - 0.5) / max(fx_u.p0.w * 0.5, 0.02), 2.0)) * fx_u.p0.z;
            s = vec4<f32>(clamp(s.rgb + vec3<f32>(ridge) * s.a, vec3<f32>(0.0), vec3<f32>(1.0)), s.a);
            out = s;
        }
        case 5: {
            // ripple: p0=(speed, strength, frequency, falloff), p1=(cx, cy, sharpness, 0)
            let c = fx_u.p1.xy;
            let d = in.uv - c;
            let dist = length(d);
            let phase = dist * fx_u.p0.z * 6.2831853 - t * fx_u.p0.x * 6.2831853;
            let atten = exp(-dist * fx_u.p0.w);
            var crest = sin(phase);
            if (fx_u.p1.z > 1.0) { crest = sign(crest) * pow(abs(crest), fx_u.p1.z); }
            let wave = crest * fx_u.p0.y * atten;
            let dir = select(vec2<f32>(0.0), d / dist, dist > 1e-5);
            out = sample_clamped(in.uv + dir * wave);
        }
        case 6: {
            // twirl: p0=(angle_rad, radius, cx, cy)
            let c = fx_u.p0.zw;
            let d = in.uv - c;
            let dist = length(d);
            let r = max(fx_u.p0.y, 0.001);
            if (dist < r) {
                let f = 1.0 - dist / r;
                let a = fx_u.p0.x * f * f;
                let ca = cos(a);
                let sa = sin(a);
                let rot = vec2<f32>(d.x * ca - d.y * sa, d.x * sa + d.y * ca);
                out = sample_clamped(c + rot);
            }
        }
        case 7: {
            // edge-fill: p0.x=mode(0=mirror, 1=tile), p0.y=extend
            let ext = 1.0 + max(fx_u.p0.y, 0.0);
            let u = (in.uv - vec2<f32>(0.5)) * ext + vec2<f32>(0.5);
            var nuv = fract(u);
            if (fx_u.p0.x < 0.5) {
                let m = abs(fract(u * 0.5) * 2.0 - vec2<f32>(1.0));
                nuv = vec2<f32>(1.0) - m;
            }
            out = sample_clamped(nuv);
        }
        case 8: {
            // mirror: p0=(angle_rad, cx, cy, 0)
            let c = fx_u.p0.yz;
            let n = vec2<f32>(cos(fx_u.p0.x), sin(fx_u.p0.x));
            let p = in.uv - c;
            let proj = dot(p, n);
            let q = select(p, p - 2.0 * proj * n, proj > 0.0);
            out = sample_clamped(c + q);
        }
        case 9: {
            // kaleidoscope: p0=(segments, angle_rad, cx, cy)
            let c = fx_u.p0.zw;
            let p = in.uv - c;
            let r = length(p);
            let seg = max(fx_u.p0.x, 2.0);
            let sector = 6.2831853 / seg;
            var a = atan2(p.y, p.x) - fx_u.p0.y;
            a = abs(((a % sector) + sector) % sector - sector * 0.5);
            let nuv = c + vec2<f32>(cos(a), sin(a)) * r;
            out = sample_clamped(nuv);
        }
        case 10: {
            // field (using pre-evaluated field texture in fx_aux): p0=(use:0=displace,1=alpha,2=color; amount_px, threshold, softness)
            let fval = textureSampleLevel(fx_aux, fx_sampler, in.uv, 0.0);
            let mode = i32(round(fx_u.p0.x));
            if (mode == 0) {
                let disp = (fval.rg * 2.0 - vec2<f32>(1.0)) * fx_u.p0.y * inv_sz;
                out = sample_clamped(in.uv + disp);
            } else if (mode == 1) {
                let soft = max(fx_u.p0.w, 0.001);
                let m = smoothstep(fx_u.p0.z - soft, fx_u.p0.z + soft, fval.r);
                out = orig * m;
            } else {
                let m = clamp(fval.r, 0.0, 1.0);
                out = vec4<f32>(mix(orig.rgb, fx_u.c0.rgb * orig.a, m), orig.a);
            }
        }
        case 11: {
            // glitch preset: p0=(slice_px, speed, color_shift, variant)
            let slice_h = max(fx_u.p0.x, 2.0);
            let row = floor(in.uv.y * sz.y / slice_h);
            let step_t = floor(t * max(fx_u.p0.y * 0.3, 1.0));
            let rnd = hash21(vec2<f32>(row + fx_u.p0.w * 13.0, step_t));
            let is_active = select(0.0, 1.0, rnd > 0.65);
            let shift = (hash21(vec2<f32>(row * 3.1, step_t + 7.0)) * 2.0 - 1.0) * 0.06 * is_active * (1.0 - prog);
            let cs = fx_u.p0.z * 0.00025 * is_active;
            let sr = sample_clamped(in.uv + vec2<f32>(shift + cs, 0.0));
            let sg = sample_clamped(in.uv + vec2<f32>(shift, 0.0));
            let sb = sample_clamped(in.uv + vec2<f32>(shift - cs, 0.0));
            out = vec4<f32>(sr.r, sg.g, sb.b, max(sr.a, max(sg.a, sb.a)));
        }

        // ---- COLOR (20..35) ----
        case 20: {
            // color-grade: p0=(exposure_gain, brightness, contrast, saturation), p1=(shoulder, 0, 0, 0)
            var c = orig_rgb * fx_u.p0.x * fx_u.p0.y;
            if (fx_u.p1.x > 0.001) {
                let sh = fx_u.p1.x;
                c = c / (vec3<f32>(1.0) + max(c, vec3<f32>(0.0)) * sh);
            }
            let pivot = select(0.5, 0.18, is_hdr);
            c = (c - vec3<f32>(pivot)) * fx_u.p0.z + vec3<f32>(pivot);
            let l = lum_rec709(c);
            c = mix(vec3<f32>(l), c, fx_u.p0.w);
            c = select(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)), max(c, vec3<f32>(0.0)), is_hdr);
            out = vec4<f32>(c * orig_a, orig_a);
        }
        case 21: {
            // hue-saturation: p0=(hue_deg, saturation, lightness, colorize), c0=tint
            var c = orig_rgb;
            if (fx_u.p0.w > 0.5) {
                let l = lum_rec709(c);
                let thsl = rgb_to_hsl_fx(fx_u.c0.rgb);
                c = hsl_to_rgb_fx(vec3<f32>(thsl.x, thsl.y, l));
            } else {
                let rad = fx_u.p0.x * 0.0174532925;
                let co = cos(rad);
                let si = sin(rad);
                let same = co + (1.0 - co) / 3.0;
                let next = (1.0 - co) / 3.0 - si / 1.7320508;
                let prev = (1.0 - co) / 3.0 + si / 1.7320508;
                c = vec3<f32>(
                    same * c.r + next * c.g + prev * c.b,
                    prev * c.r + same * c.g + next * c.b,
                    next * c.r + prev * c.g + same * c.b,
                );
                let l = lum_rec709(c);
                c = mix(vec3<f32>(l), c, fx_u.p0.y);
                let li = fx_u.p0.z;
                if (li >= 0.0) { c = c * (1.0 - li) + vec3<f32>(li); }
                else { c = c * (1.0 + li); }
            }
            out = vec4<f32>(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)) * orig_a, orig_a);
        }
        case 22: {
            // white-balance: p0=(gain_r, gain_g, gain_b, 0) in linear light
            let lin = pow(clamp(orig_rgb, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(2.2));
            let bal = clamp(lin * fx_u.p0.xyz, vec3<f32>(0.0), vec3<f32>(1.0));
            let srgb = pow(bal, vec3<f32>(1.0 / 2.2));
            out = vec4<f32>(srgb * orig_a, orig_a);
        }
        case 23: {
            // color-wheels: p0=(liftR, liftG, liftB, 0), p1=(gammaR, gammaG, gammaB, 0), p2=(gainR, gainG, gainB, 0)
            var c = orig_rgb * fx_u.p2.xyz + fx_u.p0.xyz;
            c = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
            let inv_g = vec3<f32>(1.0) / max(fx_u.p1.xyz, vec3<f32>(0.05));
            c = pow(c, inv_g);
            out = vec4<f32>(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)) * orig_a, orig_a);
        }
        case 24: {
            // keep-color: c0=targetColor, p0=(hue_range_deg, softness_deg, amount, 0)
            let hsl = rgb_to_hsl_fx(orig_rgb);
            let thsl = rgb_to_hsl_fx(fx_u.c0.rgb);
            var dh = abs(hsl.x - thsl.x) * 360.0;
            dh = min(dh, 360.0 - dh);
            let keep = 1.0 - smoothstep(fx_u.p0.x, fx_u.p0.x + max(fx_u.p0.y, 0.5), dh);
            let gray = vec3<f32>(lum_rec709(orig_rgb));
            let c = mix(gray, orig_rgb, mix(1.0 - fx_u.p0.z, 1.0, keep));
            out = vec4<f32>(c * orig_a, orig_a);
        }
        case 25: {
            // Real 8-band per-hue-wedge HSL selective color grading:
            // p0=(red..green hue), p1=(aqua..magenta hue)
            // p2=(red..green sat), p3=(aqua..magenta sat)
            // c0=(red..green lum), c1=(aqua..magenta lum)
            // c2=(highlights, shadows, 0, 0)
            var hdr_scale = 1.0;
            var srgb_c = clamp(orig_rgb, vec3<f32>(0.0), vec3<f32>(1.0));
            if (is_hdr) {
                let peak = max(orig_rgb.r, max(orig_rgb.g, orig_rgb.b));
                hdr_scale = max(peak, 1.0);
                srgb_c = linear_to_srgb(max(orig_rgb, vec3<f32>(0.0)) / hdr_scale);
            }

            let hsl = rgb_to_hsl_fx(srgb_c);
            let h_deg = fract(hsl.x) * 360.0;
            let hue_shift = eval_hsl_8band(h_deg, fx_u.p0, fx_u.p1);
            let sat_shift = eval_hsl_8band(h_deg, fx_u.p2, fx_u.p3);
            let lum_shift = eval_hsl_8band(h_deg, fx_u.c0, fx_u.c1);

            // Gate hue-band shifts smoothly by chroma so pure neutral greys stay untinted.
            let chroma_w = smoothstep(0.02, 0.12, hsl.y);
            let new_h = fract(hsl.x + (hue_shift * chroma_w) / 360.0);
            let new_s = clamp(hsl.y * (1.0 + sat_shift * chroma_w), 0.0, 1.0);
            let lum_guard = 1.0 - abs(2.0 * hsl.z - 1.0) * 0.5;
            let new_l = clamp(hsl.z + lum_shift * chroma_w * 0.45 * lum_guard, 0.0, 1.0);
            var graded = hsl_to_rgb_fx(vec3<f32>(new_h, new_s, new_l));

            let l = lum_rec709(graded);
            let hi_w = smoothstep(0.45, 1.0, l);
            let sh_w = 1.0 - smoothstep(0.0, 0.55, l);
            graded = clamp(graded + vec3<f32>(fx_u.c2.x * hi_w * 0.35 + fx_u.c2.y * sh_w * 0.35), vec3<f32>(0.0), vec3<f32>(1.0));

            let final_rgb = select(graded, srgb_to_linear(graded) * hdr_scale, is_hdr);
            out = vec4<f32>(final_rgb * orig_a, orig_a);
        }
        case 26: {
            // curves (256x1 LUT in fx_aux): p0.x = strength
            let r = textureSampleLevel(fx_aux, fx_sampler, vec2<f32>(orig_rgb.r, 0.5), 0.0).r;
            let g = textureSampleLevel(fx_aux, fx_sampler, vec2<f32>(orig_rgb.g, 0.5), 0.0).g;
            let b = textureSampleLevel(fx_aux, fx_sampler, vec2<f32>(orig_rgb.b, 0.5), 0.0).b;
            let c = mix(orig_rgb, vec3<f32>(r, g, b), fx_u.p0.x);
            out = vec4<f32>(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)) * orig_a, orig_a);
        }
        case 27: {
            // 3D LUT & color-look (single-pass texture_3d): p0.x = strength, p0.y = lut_size
            let dom_span = max(fx_u.lut_domain_max.rgb - fx_u.lut_domain_min.rgb, vec3<f32>(1e-5));
            let norm = clamp((orig_rgb - fx_u.lut_domain_min.rgb) / dom_span, vec3<f32>(0.0), vec3<f32>(1.0));
            let n = max(fx_u.p0.y, 2.0);
            let lut_uv = norm * ((n - 1.0) / n) + vec3<f32>(0.5 / n);
            let graded = textureSampleLevel(fx_lut3d, fx_sampler, lut_uv, 0.0).rgb;
            let c = mix(orig_rgb, graded, fx_u.p0.x);
            out = vec4<f32>(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)) * orig_a, orig_a);
        }
        case 28: {
            // invert: p0=(amount, keep_hue, 0, 0)
            var inv_c = vec3<f32>(1.0) - orig_rgb;
            if (fx_u.p0.y > 0.5) {
                let h = rgb_to_hsl_fx(orig_rgb);
                inv_c = hsl_to_rgb_fx(vec3<f32>(h.x, h.y, 1.0 - h.z));
            }
            let c = mix(orig_rgb, inv_c, fx_u.p0.x);
            out = vec4<f32>(c * orig_a, orig_a);
        }
        case 29: {
            // duotone & tritone: p0=(midpoint/t1, contrast, t2, softness), c0=shadow, c1=mid, c2=highlight, p1.x=is_tritone, p2=keep_share's kept
            let l = clamp((lum_rec709(orig_rgb) - 0.5) * fx_u.p0.y + 0.5, 0.0, 1.0);
            var c = vec3<f32>(0.0);
            if (fx_u.p1.x > 0.5) {
                let s = max(fx_u.p0.w, 0.01);
                let w1 = smoothstep(fx_u.p0.x - s, fx_u.p0.x + s, l);
                let w2 = smoothstep(fx_u.p0.z - s, fx_u.p0.z + s, l);
                c = mix(mix(fx_u.c0.rgb, fx_u.c1.rgb, w1), fx_u.c2.rgb, w2);
            } else {
                let t_duo = smoothstep(0.0, 1.0, clamp(l / max(fx_u.p0.x * 2.0, 0.01), 0.0, 1.0));
                c = mix(fx_u.c0.rgb, fx_u.c2.rgb, t_duo);
            }
            if (fx_u.p2.z > 0.0) { c = mix(c, orig_rgb, keep_share(orig_rgb, fx_u.p2)); }
            out = vec4<f32>(c * orig_a, orig_a);
        }
        case 30: {
            // threshold-color / luma-highlight / luma-reveal:
            // p0=(contrast, threshold, softness, mode:0=threshold-color,1=luma-highlight,2=luma-reveal), p1.x=invert, c0=color
            var l = clamp((lum_rec709(orig_rgb) - 0.5) * fx_u.p0.x + 0.5, 0.0, 1.0);
            if (fx_u.p1.x > 0.5) { l = 1.0 - l; }
            let mode = i32(round(fx_u.p0.w));
            let s = max(fx_u.p0.z, 0.005);
            if (mode == 0) {
                let m = smoothstep(fx_u.p0.y - s, fx_u.p0.y + s, l);
                let c = mix(fx_u.c0.rgb, orig_rgb, m);
                out = vec4<f32>(c * orig_a, orig_a);
            } else if (mode == 1) {
                let m = smoothstep(fx_u.p0.y - s, fx_u.p0.y + s, l) * fx_u.p1.y;
                let c = mix(orig_rgb, fx_u.c0.rgb, m);
                out = vec4<f32>(c * orig_a, orig_a);
            } else {
                let m = smoothstep(prog - s, prog + s, l);
                out = orig * m;
            }
        }
        case 31: {
            // color-remover (chroma key): c0=targetColor, p0=(range, softness, 0, 0)
            let dist = length(orig_rgb - fx_u.c0.rgb) / 1.7320508;
            let keep = smoothstep(fx_u.p0.x, fx_u.p0.x + max(fx_u.p0.y, 0.005), dist);
            out = orig * keep;
        }

        // ---- BLUR (40..45) ----
        case 40: {
            // directional-blur: p0=(length_px, angle_rad, 0, 0)
            let dir = vec2<f32>(cos(fx_u.p0.y), sin(fx_u.p0.y)) * fx_u.p0.x * inv_sz;
            var acc = vec4<f32>(0.0);
            let samples = 15;
            for (var i: i32 = -7; i <= 7; i = i + 1) {
                let f = f32(i) / 14.0;
                acc += sample_clamped(in.uv + dir * f);
            }
            out = acc / f32(samples);
        }
        case 41: {
            // zoom-blur: p0=(amount, cx, cy, 0)
            let c = fx_u.p0.yz;
            let d = in.uv - c;
            var acc = vec4<f32>(0.0);
            let samples = 16;
            for (var i: i32 = 0; i < samples; i = i + 1) {
                let f = f32(i) / f32(samples - 1);
                let scale = 1.0 - fx_u.p0.x * 0.5 * f;
                acc += sample_clamped(c + d * scale);
            }
            out = acc / f32(samples);
        }
        case 42: {
            // spin-blur: p0=(angle_rad, cx, cy, 0)
            let c = fx_u.p0.yz;
            let d = in.uv - c;
            var acc = vec4<f32>(0.0);
            let samples = 15;
            for (var i: i32 = -7; i <= 7; i = i + 1) {
                let a = fx_u.p0.x * (f32(i) / 14.0);
                let ca = cos(a);
                let sa = sin(a);
                let rot = vec2<f32>(d.x * ca - d.y * sa, d.x * sa + d.y * ca);
                acc += sample_clamped(c + rot);
            }
            out = acc / f32(samples);
        }
        case 43: {
            // focus-band (tilt-shift using blurred fx_aux): p0=(cx, cy, angle_rad, width), p1=(height, falloff, is_rect, 0)
            let p = in.uv - fx_u.p0.xy;
            let ca = cos(-fx_u.p0.z);
            let sa = sin(-fx_u.p0.z);
            let rp = vec2<f32>(p.x * ca - p.y * sa, p.x * sa + p.y * ca);
            var d = abs(rp.y) - fx_u.p0.w * 0.5;
            if (fx_u.p1.z > 0.5) {
                let q = abs(rp) - vec2<f32>(fx_u.p0.w * 0.5, fx_u.p1.x * 0.5);
                d = length(max(q, vec2<f32>(0.0)));
            }
            let blur_w = smoothstep(0.0, max(fx_u.p1.y, 0.01), max(d, 0.0));
            let blurred = textureSampleLevel(fx_aux, fx_sampler, in.uv, 0.0);
            out = mix(orig, blurred, blur_w);
        }

        // ---- LIGHT (50..55) ----
        case 50: {
            // glow: fx_aux holds blurred pass; p0=(strength, color_mix, mode:0=add,1=behind, threshold), p1=(softness, ...), c0=color
            var bloom = textureSampleLevel(fx_aux, fx_sampler, in.uv, 0.0);
            if (fx_u.p0.w > 0.0) {
                let bl = lum_rec709(bloom.rgb);
                let bmask = smoothstep(fx_u.p0.w, fx_u.p0.w + max(fx_u.p1.x, 0.05), bl);
                bloom = bloom * bmask;
            }
            let glow_tint = select(fx_u.c0.rgb, srgb_to_linear(fx_u.c0.rgb), is_hdr);
            let tinted = mix(bloom.rgb, glow_tint * max(bloom.a, lum_rec709(bloom.rgb)), fx_u.p0.y);
            let g_rgb = tinted * fx_u.p0.x;
            let mode = i32(round(fx_u.p0.z));
            if (mode == 1) {
                // behind
                let rgb = orig.rgb + g_rgb * (1.0 - orig_a);
                out = vec4<f32>(
                    select(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), max(rgb, vec3<f32>(0.0)), is_hdr),
                    clamp(orig_a + bloom.a * fx_u.p0.x, 0.0, 1.0),
                );
            } else {
                let rgb = orig.rgb + g_rgb;
                out = vec4<f32>(
                    select(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), max(rgb, vec3<f32>(0.0)), is_hdr),
                    clamp(max(orig_a, bloom.a * 0.8), 0.0, 1.0),
                );
            }
        }
        case 51: {
            // light-rays: p0=(strength, length, decay, threshold), p1=(cx, cy, softness, color_mix), c0=color
            // p2=(source:0=bright parts,1=light behind the layer, light_size, 0, 0)
            let c = fx_u.p1.xy;
            let delta = (in.uv - c) * (fx_u.p0.y / 24.0);
            var uv_cur = in.uv;
            var acc = vec3<f32>(0.0);
            var illum = 1.0;
            for (var i: i32 = 0; i < 24; i = i + 1) {
                uv_cur -= delta;
                let s = sample_bounds(uv_cur);
                let l = lum_rec709(s.rgb);
                let mask = smoothstep(fx_u.p0.w, fx_u.p0.w + max(fx_u.p1.z, 0.05), l);
                if (fx_u.p2.x > 0.5) {
                    // The layer's shapes stand in front of the light and cast shadows.
                    let span = max((fx_u.box_uv.zw - fx_u.box_uv.xy) * sz, vec2<f32>(1.0));
                    let away = length((uv_cur - c) * sz) / max(span.x, span.y);
                    let lit = 1.0 - smoothstep(0.0, max(fx_u.p2.y * 0.5, 0.001), away);
                    acc += fx_u.c0.rgb * lit * (1.0 - s.a) * illum;
                } else {
                    acc += s.rgb * mask * illum;
                }
                illum *= mix(0.82, 0.98, fx_u.p0.z);
            }
            let rays = (acc / 24.0) * fx_u.p0.x;
            let tinted = mix(rays, fx_u.c0.rgb * lum_rec709(rays), fx_u.p1.w);
            out = vec4<f32>(clamp(orig.rgb + tinted, vec3<f32>(0.0), vec3<f32>(1.0)), max(orig_a, clamp(lum_rec709(tinted), 0.0, 1.0)));
        }
        case 52: {
            // lens-flare: p0=(x, y, strength, size), p1=(style:0=glint,1=anamorphic,2=rings,3=streak, angle_rad, ghosts, thickness)
            // p2=(softness, streak length, 0, 0), c0=color
            let aspect = sz.x / sz.y;
            let p = (in.uv - fx_u.p0.xy) * vec2<f32>(aspect, 1.0);
            let ca = cos(-fx_u.p1.y);
            let sa = sin(-fx_u.p1.y);
            let rp = vec2<f32>(p.x * ca - p.y * sa, p.x * sa + p.y * ca);
            let d = length(rp);
            let sz_f = max(fx_u.p0.w, 0.05);
            let core = exp(-d * (8.0 / sz_f));
            let style = i32(round(fx_u.p1.x));
            // (reach, thinness, core, streak, ring) of each style against glint.
            var shape = array<f32, 5>(1.0, 1.0, 1.0, 1.0, 1.0);
            if (style == 1) { shape = array<f32, 5>(4.0, 1.6, 0.7, 1.4, 0.0); }
            if (style == 2) { shape = array<f32, 5>(1.0, 1.0, 1.0, 0.0, 1.8); }
            if (style == 3) { shape = array<f32, 5>(8.0, 1.0, 0.0, 1.0, 0.0); }
            let thin = 60.0 * shape[1] / max(fx_u.p1.w, 0.1) / (1.0 + 4.0 * fx_u.p2.x);
            let reach = 2.5 / sz_f / max(fx_u.p2.y, 0.1) / shape[0];
            let streak = exp(-abs(rp.y) * thin) * exp(-abs(rp.x) * reach) * shape[3];
            let ring = exp(-pow((d - 0.25 * sz_f) * 28.0, 2.0)) * 0.45 * fx_u.p1.z * shape[4];
            // Ghost opposite center
            let gp = (in.uv - (vec2<f32>(1.0) - fx_u.p0.xy)) * vec2<f32>(aspect, 1.0);
            let ghost = exp(-length(gp) * (10.0 / sz_f)) * 0.4 * fx_u.p1.z * select(1.0, 0.0, style == 3);
            let flare = (core * shape[2] + streak * 0.85 + ring + ghost) * fx_u.p0.z;
            let fc = fx_u.c0.rgb * flare + vec3<f32>(core * shape[2] * 0.5 * fx_u.p0.z);
            out = vec4<f32>(clamp(orig.rgb + fc, vec3<f32>(0.0), vec3<f32>(1.0)), max(orig_a, clamp(flare, 0.0, 1.0)));
        }
        case 53: {
            // rim-light: p0=(width_px, angle_rad, intensity, 0), p1=(edge_outside, light_only, lobes, 0)
            // p2=(lobe_px, crawl_px_s, lobe_rate, flicker), c0=color
            let w_uv = max(fx_u.p0.x, 1.0) * inv_sz;
            let dir = vec2<f32>(cos(fx_u.p0.y), sin(fx_u.p0.y));
            let a_shift = sample_bounds(in.uv - dir * w_uv).a;
            var rim = select(clamp(orig_a - a_shift, 0.0, 1.0), clamp(a_shift - orig_a, 0.0, 1.0), fx_u.p1.x > 0.5);
            if (fx_u.p1.z > 0.5) {
                // Uneven bright lobes with dark gaps that crawl along the line, stepping lobe_rate times a second.
                let step_t = select(t, floor(t * fx_u.p2.z) / max(fx_u.p2.z, 1.0), fx_u.p2.z > 0.0);
                let at = (in.uv * sz + vec2<f32>(step_t * fx_u.p2.y)) / max(fx_u.p2.x, 1.0);
                let lobe = smoothstep(0.35, 0.65, value_noise(at * 2.0 + vec2<f32>(seed * 0.37, seed * 0.71)));
                let jump = 1.0 - fx_u.p2.w * hash21(vec2<f32>(step_t * 7.0 + seed, 3.0));
                rim *= clamp(lobe * jump, 0.0, 1.0);
            }
            let glow_col = fx_u.c0.rgb * rim * fx_u.p0.z;
            if (fx_u.p1.y > 0.5) {
                out = vec4<f32>(glow_col, clamp(rim * fx_u.p0.z, 0.0, 1.0));
            } else {
                out = vec4<f32>(clamp(orig.rgb + glow_col, vec3<f32>(0.0), vec3<f32>(1.0)), max(orig_a, rim));
            }
        }

        // ---- POST FX (60..75) ----
        case 60: {
            // dithering: p0=(subdivisions, contrast, 0, 0), c0=dark, c1=light
            let cell = max(floor(sz.x / max(fx_u.p0.x, 1.0)), 1.0);
            let q_uv = (floor(in.uv * sz / cell) + vec2<f32>(0.5)) * cell * inv_sz;
            let s = sample_clamped(q_uv);
            let l = clamp((lum_rec709(s.rgb / max(s.a, 1e-5)) - 0.5) * fx_u.p0.y + 0.5, 0.0, 1.0);
            let thresh = bayer4(in.uv * sz / cell);
            let col = select(fx_u.c0.rgb, fx_u.c1.rgb, l >= thresh);
            out = vec4<f32>(col * s.a, s.a);
        }
        case 61: {
            // dot-grid: p0=(grid_rep, dot_scale, contrast, invert), c0=shadow, c1=highlight
            // p1=(keep_picture, threshold, in_highlights, pitch_px), p2.x=angle_rad, c2=dot color
            let rep = max(fx_u.p0.x, 2.0);
            if (fx_u.p1.x > 0.5) {
                // Halftone dots over the picture, only where it is darker (or brighter) than threshold.
                let pitch = select(sz.x / rep, max(fx_u.p1.w, 1.0), fx_u.p1.w > 0.0);
                let ca = cos(fx_u.p2.x);
                let sa = sin(fx_u.p2.x);
                let px = in.uv * sz;
                let g = vec2<f32>(px.x * ca + px.y * sa, px.y * ca - px.x * sa) / pitch;
                let mid = (floor(g) + vec2<f32>(0.5)) * pitch;
                let q = sample_clamped(vec2<f32>(mid.x * ca - mid.y * sa, mid.x * sa + mid.y * ca) * inv_sz);
                var tone = clamp((lum_rec709(q.rgb / max(q.a, 1e-5)) - 0.5) * fx_u.p0.z + 0.5, 0.0, 1.0);
                var limit = fx_u.p1.y;
                if ((fx_u.p1.z > 0.5) != (fx_u.p0.w > 0.5)) {
                    tone = 1.0 - tone;
                    limit = 1.0 - limit;
                }
                let inked = sqrt(clamp((limit - tone) / max(limit, 0.001), 0.0, 1.0));
                let r = inked * fx_u.p0.y * 0.1;
                let d = length(fract(g) - vec2<f32>(0.5));
                let dot_m = (1.0 - smoothstep(r - 0.05, r + 0.05, d)) * step(0.001, r);
                out = vec4<f32>(mix(orig.rgb, fx_u.c2.rgb * orig_a, dot_m), orig_a);
                break;
            }
            let grid_uv = in.uv * vec2<f32>(rep, rep * sz.y / sz.x);
            let cell_uv = (floor(grid_uv) + vec2<f32>(0.5)) / vec2<f32>(rep, rep * sz.y / sz.x);
            let s = sample_clamped(cell_uv);
            var l = clamp((lum_rec709(s.rgb / max(s.a, 1e-5)) - 0.5) * fx_u.p0.z + 0.5, 0.0, 1.0);
            if (fx_u.p0.w > 0.5) { l = 1.0 - l; }
            let d = length(fract(grid_uv) - vec2<f32>(0.5));
            let r = clamp((1.0 - l) * (fx_u.p0.y * 0.075), 0.0, 0.6);
            let dot_m = 1.0 - smoothstep(r - 0.05, r + 0.05, d);
            let col = mix(fx_u.c1.rgb, fx_u.c0.rgb, dot_m);
            out = vec4<f32>(col * s.a, s.a);
        }
        case 62: {
            // noise-mask / dissolve: p0=(threshold, scale, octaves, softness), p1=(cell_size, 0, 0, 0)
            var p = in.uv * sz;
            if (fx_u.p1.x >= 1.0) {
                p = floor(p / fx_u.p1.x) * fx_u.p1.x;
            }
            let n = fbm(p * 0.015 * fx_u.p0.y + vec2<f32>(seed * 0.17, seed * 0.31), i32(round(fx_u.p0.z)));
            let soft = max(fx_u.p0.w, 0.005);
            let m = smoothstep(fx_u.p0.x - soft, fx_u.p0.x + soft, n);
            out = orig * m;
        }
        case 63: {
            // pixelate / pixel / pixel-wipe / mosaic:
            // p0=(pixel_size_px, gap_px, progress, mode:0=pixelate,1=pixel-wipe,2=mosaic)
            // mosaic: p1.x=how strong each tile's outline is, c0=its color
            let px_sz = max(fx_u.p0.x, 1.0);
            let grid = in.uv * sz / px_sz;
            let cell = floor(grid);
            let local = fract(grid);
            let q_uv = (cell + vec2<f32>(0.5)) * px_sz * inv_sz;
            let sampled = sample_clamped(q_uv);
            let mode = i32(round(fx_u.p0.w));
            if (mode == 0) {
                out = sampled;
            } else if (mode == 1) {
                let rnd = hash21(cell + vec2<f32>(seed));
                let thr = in.uv.x * 0.7 + rnd * 0.3;
                out = select(vec4<f32>(0.0), sampled, thr <= prog);
            } else {
                // mosaic with gap
                let gap_f = clamp(fx_u.p0.y / px_sz, 0.0, 0.45);
                let in_tile = local.x >= gap_f && local.x <= (1.0 - gap_f) && local.y >= gap_f && local.y <= (1.0 - gap_f);
                let rnd = hash21(cell + vec2<f32>(seed));
                let show_m = select(0.0, 1.0, rnd <= fx_u.p0.z && in_tile);
                var tile = sampled;
                if (fx_u.p1.x > 0.0) {
                    let from_edge = min(min(local.x, 1.0 - local.x), min(local.y, 1.0 - local.y)) - gap_f;
                    let line = select(0.0, fx_u.p1.x, from_edge < 0.08);
                    tile = vec4<f32>(mix(sampled.rgb, fx_u.c0.rgb * sampled.a, line), sampled.a);
                }
                out = mix(orig, tile * show_m, clamp(fx_u.p0.z, 0.0, 1.0));
            }
        }
        case 64: {
            // Optical radial r^2 chromatic aberration & directional rgb-shift:
            // p0=(amount, dir_rad, is_radial, color_pair:0=rb,1=gm,2=rc,3=by)
            // p1=(cx, cy, 0, falloff)
            let is_radial = fx_u.p0.z > 0.5;
            let pair = i32(round(fx_u.p0.w));
            var off = vec2<f32>(cos(fx_u.p0.y), sin(fx_u.p0.y)) * fx_u.p0.x * 0.04;
            if (is_radial) {
                let center = fx_u.p1.xy;
                let delta = in.uv - center;
                let dist = length(delta);
                let dir = select(vec2<f32>(0.0), delta / dist, dist > 1e-5);
                // Physically scaled lateral chromatic aberration proportional to r^2
                let r2 = dot(delta * 2.0, delta * 2.0);
                let power = max(fx_u.p1.w, 0.5) * 0.5;
                off = dir * pow(r2, power) * fx_u.p0.x * 0.045;
            }
            if (is_radial) {
                // 5-tap spectral prism sampling for smooth optical fringe without stairsteps
                let s_m2 = sample_clamped(in.uv - off);
                let s_m1 = sample_clamped(in.uv - off * 0.5);
                let s_0  = orig;
                let s_p1 = sample_clamped(in.uv + off * 0.5);
                let s_p2 = sample_clamped(in.uv + off);
                let a_max = max(max(s_m2.a, s_p2.a), s_0.a);
                if (pair == 1) {
                    // green-magenta
                    let g = (s_p2.g * 0.65 + s_p1.g * 0.35);
                    let r = (s_m2.r * 0.65 + s_m1.r * 0.35);
                    let b = (s_m2.b * 0.65 + s_m1.b * 0.35);
                    out = vec4<f32>(r, g, b, a_max);
                } else if (pair == 2) {
                    // red-cyan
                    let r = (s_p2.r * 0.7 + s_p1.r * 0.3);
                    let g = (s_m1.g * 0.55 + s_m2.g * 0.45);
                    let b = (s_m2.b * 0.7 + s_m1.b * 0.3);
                    out = vec4<f32>(r, g, b, a_max);
                } else if (pair == 3) {
                    // blue-yellow
                    let r = (s_p2.r * 0.65 + s_p1.r * 0.35);
                    let g = (s_p1.g * 0.5 + s_0.g * 0.5);
                    let b = (s_m2.b * 0.7 + s_m1.b * 0.3);
                    out = vec4<f32>(r, g, b, a_max);
                } else {
                    // red-blue optical dispersion
                    let r = (s_p2.r * 0.68 + s_p1.r * 0.32);
                    let g = (s_p1.g * 0.2 + s_0.g * 0.6 + s_m1.g * 0.2);
                    let b = (s_m2.b * 0.68 + s_m1.b * 0.32);
                    out = vec4<f32>(r, g, b, a_max);
                }
            } else {
                let sr = sample_clamped(in.uv + off);
                let sg = orig;
                let sb = sample_clamped(in.uv - off);
                let a_max = max(sr.a, max(sg.a, sb.a));
                if (pair == 1) {
                    out = vec4<f32>(sb.r, sr.g, sb.b, a_max);
                } else if (pair == 2) {
                    out = vec4<f32>(sr.r, sb.g, sb.b, a_max);
                } else if (pair == 3) {
                    out = vec4<f32>(sr.r, sr.g, sb.b, a_max);
                } else {
                    out = vec4<f32>(sr.r, sg.g, sb.b, a_max);
                }
            }
        }
        case 65: {
            // edge-lines (Sobel edge detector): p0=(width_px, threshold, dim, keep_bg), c0=color
            let step = max(fx_u.p0.x, 1.0) * inv_sz;
            let l00 = lum_rec709(sample_clamped(in.uv + vec2<f32>(-step.x, -step.y)).rgb);
            let l10 = lum_rec709(sample_clamped(in.uv + vec2<f32>(0.0, -step.y)).rgb);
            let l20 = lum_rec709(sample_clamped(in.uv + vec2<f32>(step.x, -step.y)).rgb);
            let l01 = lum_rec709(sample_clamped(in.uv + vec2<f32>(-step.x, 0.0)).rgb);
            let l21 = lum_rec709(sample_clamped(in.uv + vec2<f32>(step.x, 0.0)).rgb);
            let l02 = lum_rec709(sample_clamped(in.uv + vec2<f32>(-step.x, step.y)).rgb);
            let l12 = lum_rec709(sample_clamped(in.uv + vec2<f32>(0.0, step.y)).rgb);
            let l22 = lum_rec709(sample_clamped(in.uv + vec2<f32>(step.x, step.y)).rgb);
            let gx = -l00 + l20 - 2.0 * l01 + 2.0 * l21 - l02 + l22;
            let gy = -l00 - 2.0 * l10 - l20 + l02 + 2.0 * l12 + l22;
            let mag = sqrt(gx * gx + gy * gy);
            let edge = smoothstep(fx_u.p0.y, fx_u.p0.y + 0.15, mag);
            if (fx_u.p0.w > 0.5) {
                let bg = orig.rgb * (1.0 - fx_u.p0.z);
                out = vec4<f32>(mix(bg, fx_u.c0.rgb * orig_a, edge), orig_a);
            } else {
                out = vec4<f32>(fx_u.c0.rgb * edge * orig_a, edge * orig_a);
            }
        }
        case 66: {
            // Organic silver-halide film grain: p0=(amount, size_px, monochrome, rate)
            let step_t = floor(t * max(fx_u.p0.w, 1.0));
            let display_luma = select(
                lum_rec709(clamp(orig_rgb, vec3<f32>(0.0), vec3<f32>(1.0))),
                lum_rec709(linear_to_srgb(clamp(orig_rgb, vec3<f32>(0.0), vec3<f32>(1.0)))),
                is_hdr,
            );
            let chroma_ratio = select(0.35, 0.0, fx_u.p0.z > 0.5);
            let gvec = eval_organic_grain(
                in.uv * sz,
                display_luma,
                step_t,
                fx_u.p0.x * 0.42,
                fx_u.p0.y,
                seed,
                chroma_ratio,
            );
            let raw_c = orig_rgb + gvec;
            let c = select(
                clamp(raw_c, vec3<f32>(0.0), vec3<f32>(1.0)),
                max(raw_c, vec3<f32>(0.0)),
                is_hdr,
            );
            out = vec4<f32>(c * orig_a, orig_a);
        }
        case 67: {
            // vignette: p0=(amount, midpoint, roundness, feather), c0=color
            let u = in.uv.x * 2.0 - 1.0;
            let v = in.uv.y * 2.0 - 1.0;
            let longer = max(sz.x, sz.y);
            let toward = max(0.0, fx_u.p0.z);
            let sx = 1.0 + (sz.x / longer - 1.0) * toward;
            let sy = 1.0 + (sz.y / longer - 1.0) * toward;
            let pwr = 2.0 + 6.0 * max(0.0, -fx_u.p0.z);
            let d_pt = pow(pow(abs(u * sx), pwr) + pow(abs(v * sy), pwr), 1.0 / pwr);
            let d_max = pow(pow(abs(sx), pwr) + pow(abs(sy), pwr), 1.0 / pwr);
            let d = d_pt / max(d_max, 1e-4);
            let fe = max(fx_u.p0.w, 0.001);
            let shade = smoothstep(fx_u.p0.y - fe * 0.5, fx_u.p0.y + fe * 0.5, d) * fx_u.p0.x;
            let c = mix(orig_rgb, fx_u.c0.rgb, shade);
            out = vec4<f32>(c * orig_a, orig_a);
        }
        case 68: {
            // speed-lines & impact-lines: p0=(count, thickness_px, opacity, angle_rad), p1=(is_impact, cx, cy, impact inner or half a streak's share of its lane), c0=color
            // p2=(length, speed against the default, fade, 0), p3=(redraws a second, variation, blend_rgb mode, impact taper)
            // Lines differ by `vary`: 1 is a variation of 0.6.
            let vary = fx_u.p3.y / 0.6;
            var line_a = 0.0;
            if (fx_u.p1.x > 0.5) {
                let p = in.uv - fx_u.p1.yz;
                let r = length(p) * 2.0;
                let ang = atan2(p.y, p.x);
                let sector = floor((ang + 3.14159265) / 6.2831853 * fx_u.p0.x);
                let rnd = hash21(vec2<f32>(sector + seed, floor(t * fx_u.p3.x)));
                let inner = fx_u.p1.w + rnd * 0.25 * vary;
                let frac_a = abs(fract((ang + 3.14159265) / 6.2831853 * fx_u.p0.x) - 0.5);
                let w = clamp(fx_u.p0.y * 0.006, 0.02, 0.45);
                line_a = select(0.0, 1.0, r > inner && frac_a < w * mix(1.0, r - inner, fx_u.p3.w)) * fx_u.p0.z;
            } else {
                let ca = cos(-fx_u.p0.w);
                let sa = sin(-fx_u.p0.w);
                let p = in.uv - vec2<f32>(0.5);
                let rp = vec2<f32>(p.x * ca - p.y * sa, p.x * sa + p.y * ca) + vec2<f32>(0.5);
                let lane = floor(rp.y * fx_u.p0.x);
                let rnd = hash21(vec2<f32>(lane + seed, 1.0 + floor(t * fx_u.p3.x)));
                let streak = fract(rp.x * 1.5 - (t * fx_u.p2.y) * (1.5 + rnd * 2.0) + rnd);
                let thin = abs(fract(rp.y * fx_u.p0.x) - 0.5);
                let tail = 1.0 - fx_u.p2.z * (1.0 - clamp(streak / fx_u.p2.x, 0.0, 1.0));
                line_a = select(0.0, 1.0, streak < fx_u.p2.x && thin < fx_u.p1.w) * fx_u.p0.z
                    * clamp(1.0 - 0.5 * vary * (1.0 - rnd), 0.0, 1.0) * tail;
            }
            let ink = blend_rgb(i32(round(fx_u.p3.z)), orig.rgb, fx_u.c0.rgb);
            out = vec4<f32>(mix(orig.rgb, ink, line_a), max(orig_a, line_a));
        }
        case 69: {
            // film-burn: p0=(amount, reach, scale, speed), c0=deep, c1=mid, c2=hot
            // p1.x=edge it burns in from (0=left,1=right,2=top,3=bottom,4=top-left corner,5=all)
            let far = vec2<f32>(1.0) - in.uv;
            var from_edge = in.uv.x;
            switch i32(round(fx_u.p1.x)) {
                case 1: { from_edge = far.x; }
                case 2: { from_edge = in.uv.y; }
                case 3: { from_edge = far.y; }
                case 4: { from_edge = length(in.uv); }
                case 5: { from_edge = min(min(in.uv.x, far.x), min(in.uv.y, far.y)); }
                default: {}
            }
            let n = fbm(in.uv * fx_u.p0.z * 3.5 + vec2<f32>(t * fx_u.p0.w, seed * 0.11), 4);
            let edge_w = smoothstep(fx_u.p0.y, 0.0, from_edge) * (0.4 + 0.9 * n);
            let burn = clamp(edge_w * fx_u.p0.x, 0.0, 1.0);
            let col = mix(mix(fx_u.c0.rgb, fx_u.c1.rgb, clamp(burn * 2.0, 0.0, 1.0)), fx_u.c2.rgb, clamp(burn * 2.0 - 1.0, 0.0, 1.0));
            out = vec4<f32>(clamp(orig.rgb + col * burn, vec3<f32>(0.0), vec3<f32>(1.0)), max(orig_a, burn));
        }
        case 70: {
            // lightning: p0=(0, jag, thickness_px, glow), c0=color, c1=core
            // p1=(start x, y, end x, y in the layer's box; the same point is a bolt down the middle)
            // p2=(redraws a second, opacity, share of each redraw it is lit, flash), p3.x=breaks
            let step_t = floor(t * fx_u.p2.x);
            let wander = fx_u.p0.y * 0.6;
            var along = in.uv.y;
            var dist = 0.0;
            let box_span = fx_u.box_uv.zw - fx_u.box_uv.xy;
            let bolt_from = (fx_u.box_uv.xy + fx_u.p1.xy * box_span) * sz;
            let bolt_run = (fx_u.p1.zw - fx_u.p1.xy) * box_span * sz;
            let bolt_len = length(bolt_run);
            if (bolt_len > 0.5) {
                let axis = bolt_run / bolt_len;
                let p = in.uv * sz - bolt_from;
                along = dot(p, axis) / bolt_len;
                // Both ends stay where they were put; the middle wanders.
                let pinned = clamp(along, 0.0, 1.0);
                let jitter = (fbm(vec2<f32>(pinned * 8.0 + step_t * 3.1, seed), 4) - 0.5) * wander
                    * 4.0 * pinned * (1.0 - pinned) * bolt_len;
                let beside = dot(p, vec2<f32>(-axis.y, axis.x)) - jitter;
                dist = length(vec2<f32>(beside, (along - pinned) * bolt_len)) * inv_sz.x;
            } else {
                let jitter = (fbm(vec2<f32>(in.uv.y * 8.0 + step_t * 3.1, seed), 4) - 0.5) * wander;
                dist = abs(in.uv.x - (0.5 + jitter));
            }
            let core_w = max(fx_u.p0.z * inv_sz.x * 0.5, 0.002);
            let core = exp(-dist / core_w);
            let halo = exp(-dist / (core_w * 6.0)) * fx_u.p0.w;
            var lit = fx_u.p2.y * select(0.0, 1.0, fract(t * fx_u.p2.x) <= fx_u.p2.z);
            let sky = fx_u.c0.rgb * (orig_a * fx_u.p2.w * 0.6 * lit);
            if (fx_u.p3.x > 0.0) {
                lit *= smoothstep(-0.08, 0.08, value_noise(vec2<f32>(along * 14.0 + step_t * 5.3, seed + 9.0)) - fx_u.p3.x);
            }
            let bolt = (fx_u.c0.rgb * halo + fx_u.c1.rgb * core) * lit + sky;
            out = vec4<f32>(clamp(orig.rgb + bolt, vec3<f32>(0.0), vec3<f32>(1.0)), max(orig_a, clamp((core + halo) * lit, 0.0, 1.0)));
        }

        // ---- UTILITY (80..95) ----
        case 80: {
            // grid-scroll-x / grid-scroll-y / noise-tile / film-roll:
            // p0=(rep_x, rep_y, speed_x, speed_y), p1=(noise-tile scale - 1, line_offset, 0, 0)
            let rep = max(fx_u.p0.xy, vec2<f32>(1.0));
            let cell_pos = in.uv * rep;
            let row = floor(cell_pos.y);
            let col = floor(cell_pos.x);
            let off_x = t * fx_u.p0.z + row * fx_u.p1.y;
            let off_y = t * fx_u.p0.w + col * fx_u.p1.y;
            let tile_uv = fract(cell_pos + vec2<f32>(off_x, off_y));
            if (abs(fx_u.p1.x) > 0.0001) {
                let zoom = max(1.0 + fx_u.p1.x, 0.001);
                out = sample_bounds((tile_uv - vec2<f32>(0.5)) / zoom + vec2<f32>(0.5));
            } else {
                out = sample_clamped(tile_uv);
            }
        }
        case 81: {
            // inward-echoes: p0=(scale_down, repeat_count, cx, cy)
            let c = fx_u.p0.zw;
            let reps = clamp(i32(round(fx_u.p0.y)), 1, 12);
            var acc = orig;
            for (var i: i32 = 1; i <= reps; i = i + 1) {
                let s = mix(1.0, max(fx_u.p0.x, 0.05), f32(i) / f32(reps));
                let nuv = c + (in.uv - c) / s;
                let samp = sample_bounds(nuv);
                acc = samp + acc * (1.0 - samp.a);
            }
            out = acc;
        }
        case 82: {
            // radial-repeat-blur: p0=(angle_rad, 0, repeats, cx), p1=(cy, 0, 0, 0)
            let c = vec2<f32>(fx_u.p0.w, fx_u.p1.x);
            let d = in.uv - c;
            let reps = clamp(i32(round(fx_u.p0.z)), 1, 16);
            var acc = vec4<f32>(0.0);
            for (var i: i32 = 0; i < reps; i = i + 1) {
                let a = fx_u.p0.x * (f32(i) / f32(reps));
                let ca = cos(a);
                let sa = sin(a);
                let rot = vec2<f32>(d.x * ca - d.y * sa, d.x * sa + d.y * ca);
                acc += sample_bounds(c + rot);
            }
            out = acc / f32(reps);
        }
        case 83: {
            // wiggle: p0=(wx_px, wy_px, speed, angle_rad)
            let dx = sin(t * fx_u.p0.z * 6.2831853 + seed) * fx_u.p0.x * inv_sz.x;
            let dy = cos(t * fx_u.p0.z * 4.7123889 + seed * 1.7) * fx_u.p0.y * inv_sz.y;
            // The way it sways, turned by angle in pixels.
            let ca = cos(fx_u.p0.w);
            let sa = sin(fx_u.p0.w);
            let aspect = sz.x / sz.y;
            out = sample_clamped(in.uv + vec2<f32>(dx * ca - dy * sa / aspect, dx * sa * aspect + dy * ca));
        }
        case 84: {
            // sharpen (unsharp mask using blurred fx_aux): p0=(amount, 0, 0, 0)
            let blurred = textureSampleLevel(fx_aux, fx_sampler, in.uv, 0.0);
            let sharp = clamp(orig.rgb + (orig.rgb - blurred.rgb) * fx_u.p0.x, vec3<f32>(0.0), vec3<f32>(1.0));
            out = vec4<f32>(sharp, orig_a);
        }
        case 85: {
            // deblock & deband: p0=(radius_px, threshold, grain, 0)
            let r = fx_u.p0.x * inv_sz;
            let s1 = sample_clamped(in.uv + vec2<f32>(r.x, 0.0));
            let s2 = sample_clamped(in.uv - vec2<f32>(r.x, 0.0));
            let s3 = sample_clamped(in.uv + vec2<f32>(0.0, r.y));
            let s4 = sample_clamped(in.uv - vec2<f32>(0.0, r.y));
            let avg = (s1 + s2 + s3 + s4) * 0.25;
            let diff = length(orig.rgb - avg.rgb);
            var res = select(orig, avg, diff < fx_u.p0.y * 2.5);
            if (fx_u.p0.z > 0.001) {
                let dither = (hash21(in.uv * sz + vec2<f32>(seed)) - 0.5) * (fx_u.p0.z / 255.0);
                res = vec4<f32>(clamp(res.rgb + vec3<f32>(dither), vec3<f32>(0.0), vec3<f32>(1.0)), res.a);
            }
            out = res;
        }
        case 86: {
            // 3d-orbit / card-flip (homography-projected UV): p0=(rot_y_rad, rot_x_rad, persp, rot_z_rad)
            // p1=(show_front, show_back, 0, 0)
            var p = in.uv - vec2<f32>(0.5);
            if (abs(fx_u.p0.w) > 0.00001) {
                let ca = cos(-fx_u.p0.w);
                let sa = sin(-fx_u.p0.w);
                let px = p * sz;
                p = vec2<f32>(px.x * ca - px.y * sa, px.x * sa + px.y * ca) * inv_sz;
            }
            let cy = cos(fx_u.p0.x);
            let sy = sin(fx_u.p0.x);
            let cx = cos(fx_u.p0.y);
            let sx = sin(fx_u.p0.y);
            let z = 1.0 + (p.x * sy + p.y * sx) * fx_u.p0.z;
            let inv_z = 1.0 / max(abs(z), 0.15);
            let u = p.x / max(abs(cy), 0.08) * inv_z + 0.5;
            let v = p.y / max(abs(cx), 0.08) * inv_z + 0.5;
            out = sample_bounds(vec2<f32>(u, v));
            let shown = select(fx_u.p1.y, fx_u.p1.x, cy * cx >= 0.0);
            if (shown < 0.5) { out = vec4<f32>(0.0); }
        }
        case 87: {
            // echo composite (fx_aux holds accumulated previous trail): p0=(decay, mode:0=add,1=screen,2=max, 0, 0), c0=tint
            let trail = textureSampleLevel(fx_aux, fx_sampler, in.uv, 0.0) * fx_u.p0.x;
            let tint_rgb = select(fx_u.c0.rgb, srgb_to_linear(fx_u.c0.rgb), is_hdr);
            let t_rgb = trail.rgb * tint_rgb;
            let mode = i32(round(fx_u.p0.y));
            if (mode == 0) {
                let sum_rgb = orig.rgb + t_rgb;
                out = vec4<f32>(
                    select(clamp(sum_rgb, vec3<f32>(0.0), vec3<f32>(1.0)), max(sum_rgb, vec3<f32>(0.0)), is_hdr),
                    clamp(max(orig_a, trail.a), 0.0, 1.0),
                );
            } else if (mode == 1) {
                let scr = select(
                    1.0 - (1.0 - orig.rgb) * (1.0 - t_rgb),
                    orig.rgb + t_rgb - orig.rgb * min(t_rgb, vec3<f32>(1.0)),
                    is_hdr,
                );
                out = vec4<f32>(max(scr, vec3<f32>(0.0)), clamp(max(orig_a, trail.a), 0.0, 1.0));
            } else {
                out = vec4<f32>(max(orig.rgb, t_rgb), max(orig_a, trail.a));
            }
        }

        // ---- GPU PROCEDURAL OPTICAL ATMOSPHERE & PARTICLES (90..93) ----
        case 90: {
            // GPU Procedural Optical Light-Leaks (multi-octave HDR film burn & prism wash):
            // p0=(opacity, size_px, speed, dir_rad), p1=(wind, turbulence, flicker, 0), c0=color, c1=color2
            let bmin = fx_u.box_uv.xy;
            let bspan = max(fx_u.box_uv.zw - bmin, vec2<f32>(1e-4));
            let luv = (in.uv - bmin) / bspan;
            if (luv.x >= 0.0 && luv.x <= 1.0 && luv.y >= 0.0 && luv.y <= 1.0) {
                let opacity = fx_u.p0.x;
                let freq = clamp(650.0 / max(fx_u.p0.y, 80.0), 0.55, 3.8);
                let spd = fx_u.p0.z * 0.004;
                let dir = vec2<f32>(cos(fx_u.p0.w), sin(fx_u.p0.w));
                let turb = clamp(fx_u.p1.y * 0.008, 0.05, 1.2);
                let flick = 1.0 - fx_u.p1.z * 0.35 * (0.5 + 0.5 * sin(t * 7.3 + seed * 1.9));
                let drift = dir * (t * spd) + vec2<f32>(seed * 0.37 - t * fx_u.p1.x * 0.004, seed * 0.71);

                // Smooth domain-warped multi-octave optical caustic wash
                let w1 = fbm(luv * freq * 1.35 + drift, 4);
                let w2 = fbm(luv * freq * 1.85 - drift * 0.65 + vec2<f32>(4.3, 8.7), 4);
                let warped = luv + vec2<f32>(w1 - 0.5, w2 - 0.5) * turb;

                // Sweeping optical light curtains from film gate edges + diagonal prism flare
                let n_main = fbm(warped * freq * 2.1 + drift * 0.85, 5);
                let n_hot = fbm(warped * freq * 3.4 - drift * 1.15 + vec2<f32>(11.2, 3.9), 4);
                let sweep = 0.5 + 0.5 * sin(dot(warped - vec2<f32>(0.5), dir) * 3.6 - t * spd * 3.5 + seed);
                let edge_bias = smoothstep(0.0, 0.9, 1.0 - abs(warped.x - 0.32) * 1.15) * 0.65
                              + smoothstep(0.0, 0.85, 1.0 - abs(warped.y - 0.65) * 1.25) * 0.35;
                let intensity = clamp((n_main * 0.72 + sweep * 0.42) * (0.55 + 0.7 * edge_bias) * flick, 0.0, 1.4);
                let hot_core = pow(clamp(n_hot * intensity * 1.25, 0.0, 1.4), 2.1);

                let c_deep = select(fx_u.c0.rgb, srgb_to_linear(fx_u.c0.rgb), is_hdr);
                let c_hot = select(fx_u.c1.rgb, srgb_to_linear(fx_u.c1.rgb), is_hdr);
                let core_white = vec3<f32>(1.0, 0.96, 0.88);
                var leak_rgb = mix(c_deep, c_hot, smoothstep(0.18, 0.82, intensity));
                leak_rgb = mix(leak_rgb, core_white, clamp(hot_core * 0.65, 0.0, 0.85));

                let hdr_boost = select(1.0, 1.65, is_hdr);
                let leak_a = clamp(intensity * opacity, 0.0, 1.0);
                let add_rgb = orig.rgb + leak_rgb * (intensity * opacity * hdr_boost);
                out = vec4<f32>(
                    select(clamp(add_rgb, vec3<f32>(0.0), vec3<f32>(1.0)), max(add_rgb, vec3<f32>(0.0)), is_hdr),
                    clamp(orig_a + leak_a * (1.0 - orig_a), 0.0, 1.0),
                );
            }
        }
        case 91: {
            // GPU Procedural Volumetric FBM Fog / Atmospheric Haze:
            // p0=(opacity, size_px, speed, dir_rad), p1=(flicker, turbulence, wind, 0), c0=color, c1=color2
            let bmin = fx_u.box_uv.xy;
            let bspan = max(fx_u.box_uv.zw - bmin, vec2<f32>(1e-4));
            let luv = (in.uv - bmin) / bspan;
            if (luv.x >= 0.0 && luv.x <= 1.0 && luv.y >= 0.0 && luv.y <= 1.0) {
                let opacity = fx_u.p0.x;
                let freq = clamp(900.0 / max(fx_u.p0.y, 120.0), 0.85, 4.5);
                let dir = vec2<f32>(cos(fx_u.p0.w), sin(fx_u.p0.w));
                let vel = dir * (fx_u.p0.z * 0.004) + vec2<f32>(fx_u.p1.z * 0.002, 0.0);
                let turb = clamp(fx_u.p1.y * 0.008, 0.05, 0.9);
                let s_off = vec2<f32>(seed * 0.41, seed * 0.83);

                // Two depth-parallaxed domain-warped FBM mist planes
                let warp = vec2<f32>(
                    fbm(luv * freq * 1.1 + vel * t * 0.6 + s_off, 4) - 0.5,
                    fbm(luv * freq * 1.1 + vel * t * 0.6 + s_off + vec2<f32>(5.7, 9.2), 4) - 0.5,
                ) * turb;
                let mist_far = fbm((luv + warp * 0.7) * freq * 1.6 + vel * t * 0.7 + s_off, 5);
                let mist_near = fbm((luv + warp) * freq * 2.8 + vel * t * 1.25 + s_off + vec2<f32>(13.1, 6.4), 5);
                let density = smoothstep(0.16, 0.86, mist_far * 0.62 + mist_near * 0.38);
                // Soft volumetric depth falloff across vertical axis (heavier low mist, airy upper haze)
                let height_mod = mix(0.68, 1.12, smoothstep(0.0, 1.0, luv.y));
                let flick = 1.0 - fx_u.p1.x * 0.35 * (0.5 + 0.5 * sin(t * 7.3 + seed * 1.9));
                let fog_a = clamp(density * height_mod * opacity * 1.35 * flick, 0.0, 1.0);

                let c_lit = select(fx_u.c0.rgb, srgb_to_linear(fx_u.c0.rgb), is_hdr);
                let c_shd = select(fx_u.c1.rgb, srgb_to_linear(fx_u.c1.rgb), is_hdr);
                let fog_rgb = mix(c_shd, c_lit, clamp(mist_near * 1.15, 0.0, 1.0));

                let comp_rgb = fog_rgb * fog_a + orig.rgb * (1.0 - fog_a);
                let comp_a = clamp(fog_a + orig_a * (1.0 - fog_a), 0.0, 1.0);
                out = vec4<f32>(
                    select(clamp(comp_rgb, vec3<f32>(0.0), vec3<f32>(1.0)), max(comp_rgb, vec3<f32>(0.0)), is_hdr),
                    comp_a,
                );
            }
        }
        case 92: {
            // GPU Procedural Optical Aperture Bokeh (multi-plane 7-blade + cat's-eye + rim ring):
            // p0=(opacity, size_px, speed, count), p1=(softness, turbulence, flicker, dir_rad), p2=(wind, 0, 0, 0)
            let bmin = fx_u.box_uv.xy;
            let bspan = max(fx_u.box_uv.zw - bmin, vec2<f32>(1e-4));
            let luv = (in.uv - bmin) / bspan;
            if (luv.x >= 0.0 && luv.x <= 1.0 && luv.y >= 0.0 && luv.y <= 1.0) {
                let box_px = bspan * sz;
                let aspect = box_px.x / max(box_px.y, 1.0);
                let opacity = fx_u.p0.x;
                let size_norm = clamp(fx_u.p0.y / max(min(box_px.x, box_px.y), 16.0), 0.04, 0.45);
                let spd = fx_u.p0.z * 0.0018;
                let density_n = clamp(fx_u.p0.w / 30.0, 0.25, 3.5);
                let soft = clamp(fx_u.p1.x, 0.04, 0.85);
                let turb = fx_u.p1.y * 0.002;
                let flick = fx_u.p1.z;
                let dir = vec2<f32>(cos(fx_u.p1.w), sin(fx_u.p1.w));

                let c_a = select(fx_u.c0.rgb, srgb_to_linear(fx_u.c0.rgb), is_hdr);
                let c_b = select(fx_u.c1.rgb, srgb_to_linear(fx_u.c1.rgb), is_hdr);
                let radial_v = luv - vec2<f32>(0.5, 0.5);
                let radial_r = length(radial_v);
                let radial_dir = select(vec2<f32>(1.0, 0.0), radial_v / radial_r, radial_r > 1e-4);

                var acc_rgb = vec3<f32>(0.0);
                var acc_a = 0.0;

                // 3 parallax depth planes (far, mid, near)
                for (var plane: i32 = 0; plane < 3; plane = plane + 1) {
                    let fp = f32(plane);
                    let grid_scale = (4.8 - fp * 1.15) * sqrt(density_n);
                    let p_coord = vec2<f32>(luv.x * aspect, luv.y) * grid_scale
                        - dir * (t * spd * (0.55 + fp * 0.35))
                        - vec2<f32>(fx_u.p2.x * 0.001 * t, 0.0);
                    let base_cell = floor(p_coord);
                    let radius_cell = clamp(size_norm * grid_scale * (0.42 + fp * 0.22), 0.16, 0.68);

                    for (var dy: i32 = -1; dy <= 1; dy = dy + 1) {
                        for (var dx: i32 = -1; dx <= 1; dx = dx + 1) {
                            let cell = base_cell + vec2<f32>(f32(dx), f32(dy));
                            let h0 = hash21(cell + vec2<f32>(seed * 1.3 + fp * 19.7, fp * 31.1));
                            if (h0 < 0.32) {
                                continue;
                            }
                            let h1 = hash21(cell + vec2<f32>(seed * 2.7 + 7.3, fp * 13.9));
                            let h2 = hash21(cell + vec2<f32>(seed * 4.1 + 17.1, fp * 23.3));
                            let h3 = hash21(cell + vec2<f32>(seed * 5.9 + 29.3, fp * 41.7));

                            let sway = vec2<f32>(
                                sin(t * (0.8 + h2 * 0.9) + h1 * 6.2831),
                                cos(t * (0.7 + h1 * 0.8) + h2 * 6.2831),
                            ) * turb * 2.2;
                            let center = cell + vec2<f32>(0.2 + h1 * 0.6, 0.2 + h2 * 0.6) + sway;
                            let dvec = p_coord - center;
                            let rad = radius_cell * (0.55 + h3 * 0.65);

                            // 7-blade rounded aperture SDF blended with circular defocus
                            let d_circ = length(dvec) - rad;
                            let d_poly = sd_aperture_ngon(dvec, rad, 7.0);
                            let d_ap = mix(d_poly, d_circ, clamp(soft * 1.15, 0.0, 1.0));

                            // Optical cat's-eye vignetting near corners of the lens
                            let cat_shift = radial_dir * (radial_r * 0.42 * rad);
                            let d_cat = length(dvec - cat_shift) - rad * 1.04;
                            let d_sdf = max(d_ap, d_cat);

                            let feather = max(rad * (0.14 + soft * 0.42), 0.02);
                            let mask = 1.0 - smoothstep(-feather, feather, d_sdf);
                            if (mask <= 0.002) {
                                continue;
                            }
                            // Spherical aberration bright rim ring
                            let norm_r = clamp(length(dvec) / max(rad, 1e-4), 0.0, 1.0);
                            let rim = 0.58 + 0.52 * smoothstep(0.62, 0.94, norm_r);
                            let f_mod = 1.0 - flick * 0.4 * (0.5 + 0.5 * sin(t * (2.5 + h3 * 4.0) + h0 * 12.0));
                            let w = mask * rim * f_mod * opacity * (0.48 + fp * 0.24);

                            let col = mix(c_a, c_b, h3);
                            // Subtle warm/cool chromatic rim fringe
                            let fringe = vec3<f32>(1.0 + 0.14 * norm_r, 1.0, 1.0 - 0.12 * norm_r);
                            acc_rgb += col * fringe * w;
                            acc_a = max(acc_a, clamp(w, 0.0, 1.0));
                        }
                    }
                }

                let hdr_boost = select(1.0, 1.5, is_hdr);
                let sum_rgb = orig.rgb + acc_rgb * hdr_boost;
                out = vec4<f32>(
                    select(clamp(sum_rgb, vec3<f32>(0.0), vec3<f32>(1.0)), max(sum_rgb, vec3<f32>(0.0)), is_hdr),
                    clamp(orig_a + acc_a * (1.0 - orig_a), 0.0, 1.0),
                );
            }
        }
        case 93: {
            // GPU Procedural Optical Embers (p2.x < 0.5) & Ballistic Sparks (p2.x >= 0.5):
            // p0=(opacity, size_px, speed, count), p1=(turbulence, wind, gravity, flicker)
            // p2=(is_sparks, dir_rad, spread_rad, lifetime), p3=(origin_x, origin_y, trail, softness)
            // c2=(emitter:0=point,1=area,2=bottom,3=top,4=left,5=right, prewarm, loop_s, 0): sparks only.
            // Embers read opacity, size, speed, count, turbulence, wind, flicker, dir and softness.
            let bmin = fx_u.box_uv.xy;
            let bspan = max(fx_u.box_uv.zw - bmin, vec2<f32>(1e-4));
            let luv = (in.uv - bmin) / bspan;
            if (luv.x >= 0.0 && luv.x <= 1.0 && luv.y >= 0.0 && luv.y <= 1.0) {
                let box_px = bspan * sz;
                let aspect = box_px.x / max(box_px.y, 1.0);
                let opacity = fx_u.p0.x;
                let size_px = max(fx_u.p0.y, 1.0);
                let speed_n = fx_u.p0.z / max(box_px.y, 64.0);
                let count_n = clamp(fx_u.p0.w / 140.0, 0.25, 4.0);
                let turb_n = fx_u.p1.x / max(box_px.x, 64.0);
                let wind_n = fx_u.p1.y / max(box_px.x, 64.0);
                let grav_n = fx_u.p1.z / max(box_px.y, 64.0);
                let flick = fx_u.p1.w;
                let is_sparks = fx_u.p2.x > 0.5;
                let life = max(fx_u.p2.w, 0.2);
                let trail_s = max(fx_u.p3.z, select(0.0, 0.045, is_sparks));

                let c_hot = select(fx_u.c0.rgb, srgb_to_linear(fx_u.c0.rgb), is_hdr);
                let c_glow = select(fx_u.c1.rgb, srgb_to_linear(fx_u.c1.rgb), is_hdr);

                var acc_rgb = vec3<f32>(0.0);
                var acc_a = 0.0;

                if (is_sparks) {
                    // Ballistic sparks bursting from (originX, originY) with gravity arc & streaked motion trail
                    let p_asp = vec2<f32>(luv.x * aspect, luv.y);
                    let orig_asp = vec2<f32>(fx_u.p3.x * aspect, fx_u.p3.y);
                    let spark_count = clamp(i32(round(fx_u.p0.w * 0.25)), 12, 48);
                    let dir_base = fx_u.p2.y - 1.5707963;
                    let spread = max(fx_u.p2.z, 0.35);
                    let r_px = (size_px / max(box_px.y, 32.0)) * 0.85;

                    for (var i: i32 = 0; i < spark_count; i = i + 1) {
                        let fi = f32(i);
                        let h0 = hash21(vec2<f32>(fi * 1.73 + seed, 11.3));
                        let h1 = hash21(vec2<f32>(fi * 3.17 + seed, 29.7));
                        let h2 = hash21(vec2<f32>(fi * 5.41 + seed, 53.1));
                        let h3 = hash21(vec2<f32>(fi * 7.89 + seed, 71.9));

                        var p_life = life * (0.55 + h0 * 0.85);
                        if (fx_u.c2.z > 0.0) {
                            // Whole lives fit the loop, so the picture repeats exactly.
                            p_life = fx_u.c2.z / max(round(fx_u.c2.z / p_life), 1.0);
                        }
                        var age = (t + h1 * p_life) % p_life;
                        if (fx_u.c2.y < 0.5) {
                            if (t < h1 * p_life) { continue; }
                            age = (t - h1 * p_life) % p_life;
                        }
                        var born = orig_asp;
                        let h4 = hash21(vec2<f32>(fi * 9.43 + seed, 97.3));
                        switch i32(round(fx_u.c2.x)) {
                            case 1: { born = vec2<f32>(h4 * aspect, fract(h4 * 57.31)); }
                            case 2: { born = vec2<f32>(h4 * aspect, 1.0); }
                            case 3: { born = vec2<f32>(h4 * aspect, 0.0); }
                            case 4: { born = vec2<f32>(0.0, h4); }
                            case 5: { born = vec2<f32>(aspect, h4); }
                            default: {}
                        }
                        let u_life = clamp(age / p_life, 0.0, 1.0);

                        let ang = dir_base + (h2 - 0.5) * spread;
                        let spd = speed_n * (0.45 + h3 * 0.95);
                        let vel = vec2<f32>(cos(ang) * spd + wind_n, sin(ang) * spd);
                        born += (vec2<f32>(sin(age * 9.0 + h0 * 6.2831), cos(age * 7.0 + h2 * 6.2831)) - vec2<f32>(sin(h0 * 6.2831), cos(h2 * 6.2831))) * turb_n;
                        let head = born + vel * age + vec2<f32>(0.0, 0.5 * grav_n * age * age);
                        let prev_age = max(age - trail_s, 0.0);
                        let tail = born + vel * prev_age + vec2<f32>(0.0, 0.5 * grav_n * prev_age * prev_age);

                        let d = dist_to_segment(p_asp, tail, head);
                        let rad = max(r_px * (0.55 + 0.7 * h0), 0.004);
                        let core = exp(-pow(d / rad, 2.0));
                        let halo = exp(-d / (rad * 3.2)) * 0.55 * (fx_u.p3.w / 0.2);
                        let fade = smoothstep(0.0, 0.08, u_life) * (1.0 - smoothstep(0.68, 1.0, u_life));
                        let flk = 1.0 - flick * 0.45 * (0.5 + 0.5 * sin(age * 26.0 + fi * 4.1));
                        let w = (core + halo) * fade * flk * opacity;
                        if (w > 0.002) {
                            acc_rgb += (c_hot * core + c_glow * halo) * (fade * flk * opacity);
                            acc_a = max(acc_a, clamp(w, 0.0, 1.0));
                        }
                    }
                } else {
                    // Multi-layer rising thermal glowing embers with sinusoidal heat shimmer
                    for (var plane: i32 = 0; plane < 3; plane = plane + 1) {
                        let fp = f32(plane);
                        let grid_n = (8.5 - fp * 1.8) * sqrt(count_n);
                        let climb = speed_n * t * (0.45 + fp * 0.35);
                        let rise = vec2<f32>(-wind_n * t * (0.6 + fp * 0.3) - sin(fx_u.p2.y) * climb, cos(fx_u.p2.y) * climb);
                        let p_coord = vec2<f32>(luv.x * aspect, luv.y) * grid_n + rise * grid_n;
                        let base_cell = floor(p_coord);
                        let rad_cell = clamp((size_px / max(box_px.y, 32.0)) * grid_n * (0.55 + fp * 0.28), 0.06, 0.38);

                        for (var dy: i32 = -1; dy <= 1; dy = dy + 1) {
                            for (var dx: i32 = -1; dx <= 1; dx = dx + 1) {
                                let cell = base_cell + vec2<f32>(f32(dx), f32(dy));
                                let h0 = hash21(cell + vec2<f32>(seed * 1.9 + fp * 17.3, fp * 29.1));
                                if (h0 < 0.42) {
                                    continue;
                                }
                                let h1 = hash21(cell + vec2<f32>(seed * 3.1 + 5.7, fp * 11.3));
                                let h2 = hash21(cell + vec2<f32>(seed * 4.7 + 13.9, fp * 19.7));
                                let h3 = hash21(cell + vec2<f32>(seed * 6.3 + 23.1, fp * 37.3));

                                let sway_x = sin(t * (1.8 + h1 * 2.2) + h2 * 6.2831) * turb_n * grid_n * 1.4;
                                let sway_y = cos(t * (1.4 + h2 * 1.9) + h1 * 6.2831) * turb_n * grid_n * 0.6;
                                let center = cell + vec2<f32>(0.2 + h1 * 0.6, 0.2 + h2 * 0.6) + vec2<f32>(sway_x, sway_y);
                                let d = length(p_coord - center);
                                let rad = rad_cell * (0.55 + h3 * 0.75);
                                let core = exp(-pow(d / max(rad * 0.55, 0.015), 2.0));
                                let halo = exp(-d / max(rad * 1.85, 0.03)) * 0.65 * (fx_u.p3.w / 0.5);
                                let flk = 1.0 - flick * 0.5 * (0.5 + 0.5 * sin(t * (9.0 + h3 * 12.0) + h0 * 25.0));
                                let w = (core + halo) * flk * opacity * (0.6 + fp * 0.2);
                                if (w > 0.002) {
                                    let ember_c = mix(c_glow, c_hot, clamp(core * 1.2 + h3 * 0.3, 0.0, 1.0));
                                    acc_rgb += ember_c * w;
                                    acc_a = max(acc_a, clamp(w, 0.0, 1.0));
                                }
                            }
                        }
                    }
                }

                let hdr_boost = select(1.0, 1.85, is_hdr);
                let sum_rgb = orig.rgb + acc_rgb * hdr_boost;
                out = vec4<f32>(
                    select(clamp(sum_rgb, vec3<f32>(0.0), vec3<f32>(1.0)), max(sum_rgb, vec3<f32>(0.0)), is_hdr),
                    clamp(orig_a + acc_a * (1.0 - orig_a), 0.0, 1.0),
                );
            }
        }
        default: {
            out = orig;
        }
    }

    return mix(orig, out, mix_amt);
}

// ============================================================================
// 6b. Pyramidal HDR Bloom & Optical Halation (13-tap Downsample + 9-tap Tent Upsample)
// ============================================================================

struct BloomUniforms {
    /// x = texel_x, y = texel_y, z = threshold (down) or filter_radius (up), w = knee (down) or weight (up)
    params: vec4<f32>,
    /// rgb = spectral halation tint, w = is_prefilter (1.0 on mip0 downsample, 0.0 otherwise)
    tint: vec4<f32>,
};

@group(0) @binding(0) var<uniform> bloom_u: BloomUniforms;
@group(0) @binding(1) var bloom_src: texture_2d<f32>;
@group(0) @binding(2) var bloom_sampler: sampler;

fn bloom_prefilter(col: vec3<f32>, threshold: f32, knee: f32) -> vec3<f32> {
    let c = max(col, vec3<f32>(0.0));
    let br = max(c.r, max(c.g, c.b));
    let k = max(knee, 1e-4);
    let soft = clamp(br - threshold + k, 0.0, 2.0 * k);
    let soft_contrib = (soft * soft) / (4.0 * k);
    let contrib = max(soft_contrib, br - threshold) / max(br, 1e-4);
    return c * contrib;
}

fn karis_weight(c: vec3<f32>) -> f32 {
    return 1.0 / (1.0 + lum_rec709(max(c, vec3<f32>(0.0))));
}

@fragment
fn fs_bloom_down(in: FsTriOut) -> @location(0) vec4<f32> {
    let dx = bloom_u.params.x;
    let dy = bloom_u.params.y;
    let uv = in.uv;

    // 13-tap Jimenez downsample filter
    let a = textureSampleLevel(bloom_src, bloom_sampler, clamp(uv + vec2<f32>(-2.0 * dx,  2.0 * dy), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
    let b = textureSampleLevel(bloom_src, bloom_sampler, clamp(uv + vec2<f32>( 0.0,       2.0 * dy), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
    let c = textureSampleLevel(bloom_src, bloom_sampler, clamp(uv + vec2<f32>( 2.0 * dx,  2.0 * dy), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
    let d = textureSampleLevel(bloom_src, bloom_sampler, clamp(uv + vec2<f32>(-2.0 * dx,  0.0),      vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
    let e = textureSampleLevel(bloom_src, bloom_sampler, uv, 0.0).rgb;
    let f = textureSampleLevel(bloom_src, bloom_sampler, clamp(uv + vec2<f32>( 2.0 * dx,  0.0),      vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
    let g = textureSampleLevel(bloom_src, bloom_sampler, clamp(uv + vec2<f32>(-2.0 * dx, -2.0 * dy), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
    let h = textureSampleLevel(bloom_src, bloom_sampler, clamp(uv + vec2<f32>( 0.0,      -2.0 * dy), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
    let i = textureSampleLevel(bloom_src, bloom_sampler, clamp(uv + vec2<f32>( 2.0 * dx, -2.0 * dy), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
    let j = textureSampleLevel(bloom_src, bloom_sampler, clamp(uv + vec2<f32>(-dx,  dy), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
    let k = textureSampleLevel(bloom_src, bloom_sampler, clamp(uv + vec2<f32>( dx,  dy), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
    let l = textureSampleLevel(bloom_src, bloom_sampler, clamp(uv + vec2<f32>(-dx, -dy), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
    let m = textureSampleLevel(bloom_src, bloom_sampler, clamp(uv + vec2<f32>( dx, -dy), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;

    var res = vec3<f32>(0.0);
    if (bloom_u.tint.w > 0.5) {
        // Prefilter pass with Karis-weighted 5-group average to prevent firefly shimmering
        let th = bloom_u.params.z;
        let kn = bloom_u.params.w;
        let g0 = bloom_prefilter((j + k + l + m) * 0.25, th, kn);
        let g1 = bloom_prefilter((a + b + d + e) * 0.25, th, kn);
        let g2 = bloom_prefilter((b + c + e + f) * 0.25, th, kn);
        let g3 = bloom_prefilter((d + e + g + h) * 0.25, th, kn);
        let g4 = bloom_prefilter((e + f + h + i) * 0.25, th, kn);
        let w0 = karis_weight(g0) * 0.5;
        let w1 = karis_weight(g1) * 0.125;
        let w2 = karis_weight(g2) * 0.125;
        let w3 = karis_weight(g3) * 0.125;
        let w4 = karis_weight(g4) * 0.125;
        res = (g0 * w0 + g1 * w1 + g2 * w2 + g3 * w3 + g4 * w4) / max(w0 + w1 + w2 + w3 + w4, 1e-4);
    } else {
        res = e * 0.125
            + (a + c + g + i) * 0.03125
            + (b + d + f + h) * 0.0625
            + (j + k + l + m) * 0.125;
    }
    return vec4<f32>(max(res, vec3<f32>(0.0)), 1.0);
}

@fragment
fn fs_bloom_up(in: FsTriOut) -> @location(0) vec4<f32> {
    let rad = max(bloom_u.params.z, 1.0);
    let dx = bloom_u.params.x * rad;
    let dy = bloom_u.params.y * rad;
    let uv = in.uv;

    // 9-tap tent filter upsample
    let a = textureSampleLevel(bloom_src, bloom_sampler, clamp(uv + vec2<f32>(-dx,  dy), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
    let b = textureSampleLevel(bloom_src, bloom_sampler, clamp(uv + vec2<f32>(0.0,  dy), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
    let c = textureSampleLevel(bloom_src, bloom_sampler, clamp(uv + vec2<f32>( dx,  dy), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
    let d = textureSampleLevel(bloom_src, bloom_sampler, clamp(uv + vec2<f32>(-dx, 0.0), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
    let e = textureSampleLevel(bloom_src, bloom_sampler, uv, 0.0).rgb;
    let f = textureSampleLevel(bloom_src, bloom_sampler, clamp(uv + vec2<f32>( dx, 0.0), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
    let g = textureSampleLevel(bloom_src, bloom_sampler, clamp(uv + vec2<f32>(-dx, -dy), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
    let h = textureSampleLevel(bloom_src, bloom_sampler, clamp(uv + vec2<f32>(0.0, -dy), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
    let i = textureSampleLevel(bloom_src, bloom_sampler, clamp(uv + vec2<f32>( dx, -dy), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;

    let tent = (e * 4.0 + (b + d + f + h) * 2.0 + (a + c + g + i)) / 16.0;
    return vec4<f32>(max(tent, vec3<f32>(0.0)) * bloom_u.tint.rgb * bloom_u.params.w, 1.0);
}

// ============================================================================
// 7. Scene Finish (blackLift, halation, vignette, grain, soften, haze) + AgX + Letterbox + Dither
// ============================================================================

struct FinishUniforms {
    /// x = black_lift, y = halation, z = vignette, w = grain
    f0: vec4<f32>,
    /// x = soften, y = haze, z = dither_mode (0=none, 1=ordered, 2=blue-noise), w = time_s
    f1: vec4<f32>,
    /// x = width, y = height, z = letterbox_bar_px, w = frame_index
    viewport: vec4<f32>,
    /// x = is_linear_hdr (0 or 1), y = bloom_strength, z = exposure_gain, w = 0
    hdr: vec4<f32>,
};

@group(0) @binding(0) var<uniform> fin_u: FinishUniforms;
@group(0) @binding(1) var fin_src: texture_2d<f32>;
@group(0) @binding(2) var fin_blur: texture_2d<f32>;
@group(0) @binding(3) var fin_sampler: sampler;
@group(0) @binding(4) var fin_bloom: texture_2d<f32>;

fn interleaved_gradient_noise(px: vec2<f32>) -> f32 {
    let magic = vec3<f32>(0.06711056, 0.00583715, 52.9829189);
    return fract(magic.z * fract(dot(px, magic.xy)));
}

@fragment
fn fs_finish(in: FsTriOut) -> @location(0) vec4<f32> {
    let px = in.uv * fin_u.viewport.xy;
    let bar = fin_u.viewport.z;
    if (bar > 0.0 && (px.y < bar || px.y > fin_u.viewport.y - bar)) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }

    let base = textureSampleLevel(fin_src, fin_sampler, in.uv, 0.0);
    let blurred = textureSampleLevel(fin_blur, fin_sampler, in.uv, 0.0);
    let is_hdr = fin_u.hdr.x > 0.5;
    var col = base.rgb;

    if (is_hdr) {
        // ---- Linear-Light HDR Optics -> AgX Filmic Tone-Mapping -> Display Finish ----
        // 1. Optical soften in linear light
        if (fin_u.f1.x > 0.001) {
            col = mix(col, blurred.rgb, clamp(fin_u.f1.x * 0.45, 0.0, 0.6));
        }

        // 2. Pyramidal HDR bloom + red/orange optical halation in linear light
        let hal = fin_u.f0.y;
        let bloom_amt = fin_u.hdr.y;
        if (hal > 0.001 || bloom_amt > 0.001) {
            let pyr = max(textureSampleLevel(fin_bloom, fin_sampler, in.uv, 0.0).rgb, vec3<f32>(0.0));
            // Spectral optical halation scatter: strong red-orange reflection off film base
            let hal_tint = vec3<f32>(1.0, 0.28, 0.07);
            col += pyr * hal_tint * (hal * 0.85) + pyr * (bloom_amt * 0.55);
        }

        // 3. Atmospheric haze lift in linear light
        if (fin_u.f1.y > 0.001) {
            let haze_lin = srgb_to_linear(vec3<f32>(0.78, 0.80, 0.84));
            col = mix(col, haze_lin, clamp(fin_u.f1.y * 0.22, 0.0, 0.35));
        }

        // 4. Optical lens vignette in linear light
        if (fin_u.f0.z > 0.001) {
            let d = length((in.uv - vec2<f32>(0.5)) * 2.0);
            let vig = smoothstep(0.65, 1.45, d) * fin_u.f0.z * 0.65;
            col *= (1.0 - vig);
        }

        // 5. AgX Filmic Tone-Mapping (linear HDR -> display-encoded sRGB [0, 1])
        let exp_gain = max(fin_u.hdr.z, 0.01);
        col = agx_tonemap(max(col, vec3<f32>(0.0)) * exp_gain);

        // 6. Matte black lift (print toe) in display space
        if (fin_u.f0.x > 0.0001) {
            let lift = clamp(fin_u.f0.x, 0.0, 0.25);
            col = col * (1.0 - lift) + vec3<f32>(lift);
        }

        // 7. Organic silver-halide film grain (midtone-peaked, shadow/highlight rolloff, subtle chroma)
        if (fin_u.f0.w > 0.001) {
            let step_t = floor(fin_u.f1.w * 24.0);
            let luma = lum_rec709(col);
            let g = eval_organic_grain(px, luma, step_t, fin_u.f0.w * 0.22, 1.35, 17.0, 0.24);
            col += g;
        }

        // 8. Export dithering (blue-noise default on LinearHdr to eliminate 8-bit gradient banding)
        let dmode = i32(round(fin_u.f1.z));
        if (dmode == 1) {
            let n = (bayer4(px) - 0.5) / 255.0;
            col += vec3<f32>(n);
        } else {
            let n = (interleaved_gradient_noise(px + vec2<f32>(fin_u.viewport.w * 11.0, fin_u.viewport.w * 7.0)) - 0.5) / 255.0;
            col += vec3<f32>(n);
        }

        return vec4<f32>(clamp(col, vec3<f32>(0.0), vec3<f32>(1.0)), clamp(base.a, 0.0, 1.0));
    }

    // ---- Legacy Srgb Finish Path (preserves golden_gpu_parity 100%) ----
    // Soften
    if (fin_u.f1.x > 0.001) {
        col = mix(col, blurred.rgb, clamp(fin_u.f1.x * 0.45, 0.0, 0.6));
    }

    // Warm film halation from bright blurred highlights
    if (fin_u.f0.y > 0.001) {
        let bluma = lum_rec709(blurred.rgb);
        let halo_m = smoothstep(0.62, 0.98, bluma) * fin_u.f0.y;
        col += vec3<f32>(1.0, 0.34, 0.16) * halo_m * 0.45;
    }

    // Atmospheric haze lift
    if (fin_u.f1.y > 0.001) {
        col = mix(col, vec3<f32>(0.78, 0.80, 0.84), clamp(fin_u.f1.y * 0.22, 0.0, 0.35));
    }

    // Black lift (matte toe)
    if (fin_u.f0.x > 0.0001) {
        let lift = clamp(fin_u.f0.x, 0.0, 0.25);
        col = col * (1.0 - lift) + vec3<f32>(lift);
    }

    // Vignette
    if (fin_u.f0.z > 0.001) {
        let d = length((in.uv - vec2<f32>(0.5)) * 2.0);
        let vig = smoothstep(0.65, 1.45, d) * fin_u.f0.z * 0.65;
        col *= (1.0 - vig);
    }

    // Organic silver-halide film grain (midtone-peaked, shadow/highlight rolloff, subtle chroma)
    if (fin_u.f0.w > 0.001) {
        let step_t = floor(fin_u.f1.w * 24.0);
        let luma = lum_rec709(clamp(col, vec3<f32>(0.0), vec3<f32>(1.0)));
        let g = eval_organic_grain(px, luma, step_t, fin_u.f0.w * 0.22, 1.35, 17.0, 0.22);
        col += g;
    }

    // Export dithering (1 = ordered 4x4 Bayer, 2 = blue-noise / interleaved gradient noise)
    let dmode = i32(round(fin_u.f1.z));
    if (dmode == 1) {
        let n = (bayer4(px) - 0.5) / 255.0;
        col += vec3<f32>(n);
    } else if (dmode == 2) {
        let n = (interleaved_gradient_noise(px + vec2<f32>(fin_u.viewport.w * 11.0, fin_u.viewport.w * 7.0)) - 0.5) / 255.0;
        col += vec3<f32>(n);
    }

    return vec4<f32>(clamp(col, vec3<f32>(0.0), vec3<f32>(1.0)), base.a);
}

// ============================================================================
// 8. Multi-sample shutter motion blur accumulation
// ============================================================================

struct AccumUniforms {
    /// x = weight (1 / sample_count), y = 1 to change the light on the way: into linear light in
    /// `fs_accum`, out of it in `fs_accum_resolve`; z = 0, w = 0
    params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> accum_u: AccumUniforms;
@group(0) @binding(1) var accum_src: texture_2d<f32>;
@group(0) @binding(2) var accum_sampler: sampler;

@fragment
fn fs_accum(in: FsTriOut) -> @location(0) vec4<f32> {
    var s = textureSampleLevel(accum_src, accum_sampler, in.uv, 0.0);
    if (accum_u.params.y > 0.5) {
        s = vec4<f32>(srgb_to_linear(s.rgb), s.a);
    }
    return s * accum_u.params.x;
}

@fragment
fn fs_accum_resolve(in: FsTriOut) -> @location(0) vec4<f32> {
    var s = textureSampleLevel(accum_src, accum_sampler, in.uv, 0.0);
    if (accum_u.params.y > 0.5) {
        s = vec4<f32>(linear_to_srgb(s.rgb), s.a);
    }
    return clamp(s, vec4<f32>(0.0), vec4<f32>(1.0));
}

// ============================================================================
// 9. Stylized 3D/Surface Layer Materials (extrude, chrome, glass, ink-bleed)
// ============================================================================

struct MaterialUniforms {
    /// x = kind (0=extrude, 1=chrome, 2=glass, 3=ink-bleed), y = depth_px, z = bevel_px, w = light_angle_rad
    p0: vec4<f32>,
    /// x = roughness, y = metallic, z = refraction, w = intensity
    p1: vec4<f32>,
    /// rgb = tint color (sRGB), w = has_tint (0 or 1)
    tint: vec4<f32>,
    /// x = 1/width, y = 1/height, z = raster_scale, w = is_linear_hdr (0 or 1)
    viewport: vec4<f32>,
};

@group(0) @binding(0) var<uniform> mat_u: MaterialUniforms;
@group(0) @binding(1) var mat_src: texture_2d<f32>;
@group(0) @binding(2) var mat_backdrop: texture_2d<f32>;
@group(0) @binding(3) var mat_sampler: sampler;

fn mat_hash21(p: vec2<f32>) -> f32 {
    var p3 = fract(vec3<f32>(p.x, p.y, p.x) * 0.1031);
    p3 += vec3<f32>(dot(p3, p3.yzx + vec3<f32>(33.33)));
    return fract((p3.x + p3.y) * p3.z);
}

fn mat_vnoise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = mat_hash21(i);
    let b = mat_hash21(i + vec2<f32>(1.0, 0.0));
    let c = mat_hash21(i + vec2<f32>(0.0, 1.0));
    let d = mat_hash21(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

fn mat_fbm3(p: vec2<f32>) -> f32 {
    var v = 0.0;
    var amp = 0.5;
    var q = p;
    for (var i = 0; i < 3; i = i + 1) {
        v += amp * mat_vnoise(q);
        q = q * 2.03 + vec2<f32>(17.1, 31.7);
        amp *= 0.5;
    }
    return v;
}

fn mat_bevel_normal(uv: vec2<f32>, radius_px: f32, texel: vec2<f32>) -> vec3<f32> {
    let r = max(radius_px, 1.0) * texel;
    let a_l = textureSampleLevel(mat_src, mat_sampler, clamp(uv - vec2<f32>(r.x, 0.0), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).a;
    let a_r = textureSampleLevel(mat_src, mat_sampler, clamp(uv + vec2<f32>(r.x, 0.0), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).a;
    let a_u = textureSampleLevel(mat_src, mat_sampler, clamp(uv - vec2<f32>(0.0, r.y), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).a;
    let a_d = textureSampleLevel(mat_src, mat_sampler, clamp(uv + vec2<f32>(0.0, r.y), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).a;
    let d_r = r * 0.7071;
    let a_ul = textureSampleLevel(mat_src, mat_sampler, clamp(uv + vec2<f32>(-d_r.x, -d_r.y), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).a;
    let a_ur = textureSampleLevel(mat_src, mat_sampler, clamp(uv + vec2<f32>(d_r.x, -d_r.y), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).a;
    let a_dl = textureSampleLevel(mat_src, mat_sampler, clamp(uv + vec2<f32>(-d_r.x, d_r.y), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).a;
    let a_dr = textureSampleLevel(mat_src, mat_sampler, clamp(uv + vec2<f32>(d_r.x, d_r.y), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).a;
    let gx = (a_r - a_l) + 0.5 * ((a_ur + a_dr) - (a_ul + a_dl));
    let gy = (a_d - a_u) + 0.5 * ((a_dl + a_dr) - (a_ul + a_ur));
    return normalize(vec3<f32>(-gx * 2.2, -gy * 2.2, 0.58));
}

fn mat_studio_env(refl: vec3<f32>, rough: f32, light_angle: f32, is_hdr: bool) -> vec3<f32> {
    let ca = cos(light_angle);
    let sa = sin(light_angle);
    let rx = refl.x * ca - refl.y * sa;
    let ry = refl.x * sa + refl.y * ca;
    let sky_t = clamp(ry * 0.5 + 0.5, 0.0, 1.0);
    let top_col = vec3<f32>(0.96, 0.98, 1.04);
    let mid_dark = vec3<f32>(0.10, 0.13, 0.19);
    let bot_col = vec3<f32>(0.42, 0.45, 0.52);
    // Crisp dark studio horizon reflection band that softens with roughness
    let band_w = mix(0.08, 0.42, rough);
    let horizon = exp(-((ry - 0.04) * (ry - 0.04)) / max(band_w * band_w, 0.002));
    var env = mix(bot_col, top_col, smoothstep(0.18, 0.84, sky_t));
    env = mix(env, mid_dark, horizon * (1.0 - rough * 0.45));
    // Overhead studio softbox strip
    let strip_w = mix(0.14, 0.55, rough);
    let softbox = exp(-((ry - 0.58) * (ry - 0.58)) / max(strip_w * strip_w, 0.004))
        * (0.7 + 0.3 * cos(rx * 3.14159));
    let peak_boost = select(0.75, 1.85, is_hdr);
    env += vec3<f32>(1.0, 0.99, 0.96) * softbox * peak_boost;
    return env;
}

@fragment
fn fs_material(in: FsTriOut) -> @location(0) vec4<f32> {
    let kind = i32(round(mat_u.p0.x));
    let depth_px = max(mat_u.p0.y, 0.0);
    let bevel_px = max(mat_u.p0.z, 0.0);
    let light_angle = mat_u.p0.w;
    let rough = clamp(mat_u.p1.x, 0.0, 1.0);
    let metallic = clamp(mat_u.p1.y, 0.0, 1.0);
    let refraction = clamp(mat_u.p1.z, 0.0, 1.0);
    let intensity = clamp(mat_u.p1.w, 0.0, 2.0);
    let texel = mat_u.viewport.xy;
    let scale = max(mat_u.viewport.z, 0.1);
    let is_hdr = mat_u.viewport.w > 0.5;
    let has_tint = mat_u.tint.a > 0.5;
    let tint_rgb = select(mat_u.tint.rgb, srgb_to_linear(mat_u.tint.rgb), is_hdr);

    let base = textureSampleLevel(mat_src, mat_sampler, in.uv, 0.0);
    let base_rgb = base.rgb / max(base.a, 1e-5);
    let ldir = vec2<f32>(cos(light_angle), sin(light_angle));
    let l3 = normalize(vec3<f32>(ldir.x, ldir.y, 0.72));

    if (kind == 0) {
        // 0: 3D Extrude (bounded 24-step directional extrusion + bevel specular)
        let ext_len = clamp(depth_px * scale, 0.0, 160.0);
        var ext_col = vec4<f32>(0.0);
        if (ext_len > 0.25) {
            let step_vec = vec2<f32>(-ldir.x, -ldir.y) * (ext_len / 24.0) * texel;
            for (var i = 1; i <= 24; i = i + 1) {
                let suv = in.uv - step_vec * f32(i);
                if (suv.x < 0.0 || suv.x > 1.0 || suv.y < 0.0 || suv.y > 1.0) {
                    continue;
                }
                let s = textureSampleLevel(mat_src, mat_sampler, suv, 0.0);
                if (s.a > 0.01) {
                    let frac = f32(i) / 24.0;
                    let s_rgb = s.rgb / max(s.a, 1e-5);
                    let side_base = select(s_rgb, mix(s_rgb, tint_rgb, 0.65), has_tint);
                    let shade = mix(0.64, 0.18, frac);
                    let wall_rgb = side_base * shade;
                    let cand = vec4<f32>(wall_rgb * s.a, s.a);
                    // Front-to-back accumulation so shallowest extruded slices occlude deeper ones
                    ext_col = ext_col + cand * (1.0 - ext_col.a);
                    if (ext_col.a > 0.995) {
                        break;
                    }
                }
            }
        }
        var front = base;
        if (base.a > 0.005) {
            let n = mat_bevel_normal(in.uv, max(bevel_px, 1.5) * scale, texel);
            let ndl = dot(n, l3);
            let half_v = normalize(l3 + vec3<f32>(0.0, 0.0, 1.0));
            let spec = pow(max(dot(n, half_v), 0.0), mix(36.0, 6.0, rough)) * 0.55 * intensity;
            let bevel_delta = (ndl - 0.55) * 0.48 * intensity;
            var f_rgb = max(base_rgb + vec3<f32>(bevel_delta + spec), vec3<f32>(0.0));
            if (!is_hdr) {
                f_rgb = clamp(f_rgb, vec3<f32>(0.0), vec3<f32>(1.0));
            }
            front = vec4<f32>(f_rgb * base.a, base.a);
        }
        // Composite front face over extruded 3D body
        return front + ext_col * (1.0 - front.a);
    }

    if (kind == 1) {
        // 1: Metallic Chrome (analytic studio HDRI reflection + Fresnel rim)
        if (base.a <= 0.002) {
            return vec4<f32>(0.0);
        }
        let n_edge = mat_bevel_normal(in.uv, max(bevel_px, 2.0) * scale, texel);
        // Subtle spatial curvature across glyph interior for fluid metallic sheen
        let curve = vec2<f32>(sin(in.uv.x * 9.0) * 0.18, cos(in.uv.y * 7.0) * 0.22);
        let n = normalize(vec3<f32>(n_edge.x + curve.x, n_edge.y + curve.y, max(n_edge.z, 0.25)));
        let view_v = vec3<f32>(0.0, 0.0, 1.0);
        let refl = reflect(-view_v, n);
        let env = mat_studio_env(refl, rough, light_angle, is_hdr);
        let half_v = normalize(l3 + view_v);
        let spec = pow(max(dot(n, half_v), 0.0), mix(56.0, 8.0, rough)) * (0.7 + 0.5 * intensity);
        let fresnel = 0.22 + 0.78 * pow(1.0 - clamp(n.z, 0.0, 1.0), 3.5);
        let metal = max(metallic, 0.82);
        let tint_mul = select(mix(vec3<f32>(0.92, 0.94, 0.98), base_rgb, 0.35), tint_rgb, has_tint);
        var col = mix(base_rgb, env * tint_mul, clamp(metal * intensity, 0.0, 1.0));
        col += vec3<f32>(1.0, 0.99, 0.97) * (spec * 0.55 + fresnel * 0.32 * intensity);
        if (!is_hdr) {
            col = clamp(col, vec3<f32>(0.0), vec3<f32>(1.0));
        }
        return vec4<f32>(col * base.a, base.a);
    }

    if (kind == 2) {
        // 2: Optical Glass (live backdrop refraction + RGB chromatic dispersion + Fresnel rim)
        if (base.a <= 0.002) {
            return vec4<f32>(0.0);
        }
        let n = mat_bevel_normal(in.uv, max(bevel_px, 2.5) * scale, texel);
        let refr_amt = max(refraction, 0.45) * max(depth_px, 6.0) * 0.45 * scale * intensity;
        let disp = 0.22 * refr_amt;
        let uv_r = clamp(in.uv + n.xy * (refr_amt + disp) * texel, vec2<f32>(0.0), vec2<f32>(1.0));
        let uv_g = clamp(in.uv + n.xy * refr_amt * texel, vec2<f32>(0.0), vec2<f32>(1.0));
        let uv_b = clamp(in.uv + n.xy * (refr_amt - disp) * texel, vec2<f32>(0.0), vec2<f32>(1.0));
        var bg_col = vec3<f32>(
            textureSampleLevel(mat_backdrop, mat_sampler, uv_r, 0.0).r,
            textureSampleLevel(mat_backdrop, mat_sampler, uv_g, 0.0).g,
            textureSampleLevel(mat_backdrop, mat_sampler, uv_b, 0.0).b,
        );
        if (rough > 0.05) {
            let fr = rough * 4.0 * scale * texel;
            let b1 = textureSampleLevel(mat_backdrop, mat_sampler, clamp(uv_g + vec2<f32>(fr.x, 0.0), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
            let b2 = textureSampleLevel(mat_backdrop, mat_sampler, clamp(uv_g - vec2<f32>(fr.x, 0.0), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
            let b3 = textureSampleLevel(mat_backdrop, mat_sampler, clamp(uv_g + vec2<f32>(0.0, fr.y), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
            let b4 = textureSampleLevel(mat_backdrop, mat_sampler, clamp(uv_g - vec2<f32>(0.0, fr.y), vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
            bg_col = mix(bg_col, (b1 + b2 + b3 + b4) * 0.25, rough * 0.75);
        }
        let glass_tint = select(base_rgb, tint_rgb, has_tint);
        let fresnel = pow(1.0 - clamp(n.z, 0.0, 1.0), 3.0);
        let half_v = normalize(l3 + vec3<f32>(0.0, 0.0, 1.0));
        let spec = pow(max(dot(n, half_v), 0.0), mix(42.0, 8.0, rough)) * 0.65 * intensity;
        var col = mix(bg_col, glass_tint, 0.22 + 0.18 * rough) + vec3<f32>(1.0) * (fresnel * 0.48 * intensity + spec);
        if (!is_hdr) {
            col = clamp(col, vec3<f32>(0.0), vec3<f32>(1.0));
        }
        return vec4<f32>(col * base.a, base.a);
    }

    // 3: Ink-Bleed (organic paper-fiber absorption edge feather + capillary rim darkening)
    let px = in.uv / max(texel, vec2<f32>(1e-6));
    let fiber = mat_fbm3(px * (0.14 / scale));
    let fine = mat_vnoise(px * (0.55 / scale) + vec2<f32>(11.3, 5.7));
    let spread_px = clamp((depth_px * 0.35 + bevel_px + 2.0) * scale * intensity, 1.0, 28.0);
    let r_local = spread_px * (0.45 + 1.15 * fiber) * texel;
    var acc_a = base.a * 0.42;
    var acc_rgb = base.rgb * 0.42;
    var w_sum = 0.42;
    var dirs = array<vec2<f32>, 8>(
        vec2<f32>(1.0, 0.0),
        vec2<f32>(-1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, -1.0),
        vec2<f32>(0.7071, 0.7071),
        vec2<f32>(-0.7071, 0.7071),
        vec2<f32>(0.7071, -0.7071),
        vec2<f32>(-0.7071, -0.7071),
    );
    for (var i = 0; i < 8; i = i + 1) {
        let off = dirs[i] * r_local;
        let s = textureSampleLevel(mat_src, mat_sampler, clamp(in.uv + off, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0);
        let w = 0.0725 * (0.7 + 0.6 * fiber);
        acc_a += s.a * w;
        acc_rgb += s.rgb * w;
        w_sum += w;
    }
    let bled_a = clamp((acc_a / w_sum) * (0.82 + 0.38 * fiber), 0.0, 1.0);
    let out_a = max(base.a * (0.9 + 0.1 * fine), smoothstep(0.08, 0.72, bled_a));
    if (out_a <= 0.002) {
        return vec4<f32>(0.0);
    }
    var ink_rgb = (acc_rgb / max(acc_a, 1e-5));
    if (has_tint) {
        ink_rgb = mix(ink_rgb, tint_rgb, 0.35);
    }
    // Capillary coffee-ring rim pooling + subtle paper tooth texture
    let rim = smoothstep(0.05, 0.45, out_a) * (1.0 - smoothstep(0.55, 0.96, out_a));
    let tooth = mix(1.0, 0.84 + 0.28 * fine, rough * 0.7 + 0.25);
    var col = ink_rgb * tooth * (1.0 - rim * 0.26 * intensity);
    if (!is_hdr) {
        col = clamp(col, vec3<f32>(0.0), vec3<f32>(1.0));
    }
    return vec4<f32>(col * out_a, out_a);
}

// ============================================================================
// 10. Bounded-Uniform Procedural WGSL Backdrops (5 presets, Metal-safe)
// ============================================================================

struct ProceduralUniforms {
    color_a: vec4<f32>,
    color_b: vec4<f32>,
    color_c: vec4<f32>,
    /// x = preset_id (0..4), y = time * speed, z = scale, w = detail
    p0: vec4<f32>,
    /// x = contrast, y = seed, z = intensity, w = is_linear_hdr (0 or 1)
    p1: vec4<f32>,
    /// x = width, y = height, z = aspect, w = unused
    viewport: vec4<f32>,
};

@group(0) @binding(0) var<uniform> proc_u: ProceduralUniforms;

fn proc_hash2(p: vec2<f32>, seed: f32) -> vec2<f32> {
    let q = vec2<f32>(
        dot(p, vec2<f32>(127.1, 311.7)) + seed * 17.3,
        dot(p, vec2<f32>(269.5, 183.3)) + seed * 31.7,
    );
    return fract(sin(q) * 43758.5453);
}

fn proc_noise(p: vec2<f32>, seed: f32) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = proc_hash2(i, seed).x;
    let b = proc_hash2(i + vec2<f32>(1.0, 0.0), seed).x;
    let c = proc_hash2(i + vec2<f32>(0.0, 1.0), seed).x;
    let d = proc_hash2(i + vec2<f32>(1.0, 1.0), seed).x;
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

fn proc_fbm4(p: vec2<f32>, seed: f32, detail: f32) -> f32 {
    var sum = 0.0;
    var amp = 0.5;
    var norm = 0.0;
    var q = p;
    let gain = mix(0.38, 0.62, detail);
    for (var i = 0; i < 4; i = i + 1) {
        sum += amp * proc_noise(q, seed + f32(i) * 5.0);
        norm += amp;
        q = vec2<f32>(q.x * 1.65 - q.y * 1.15, q.x * 1.15 + q.y * 1.65) + vec2<f32>(13.1, 7.7);
        amp *= gain;
    }
    return sum / max(norm, 1e-5);
}

fn proc_apply_contrast(c: vec3<f32>, contrast: f32, is_hdr: bool) -> vec3<f32> {
    let pivot = select(0.5, 0.18, is_hdr);
    let out_c = (c - vec3<f32>(pivot)) * contrast + vec3<f32>(pivot);
    if (is_hdr) {
        return max(out_c, vec3<f32>(0.0));
    }
    return clamp(out_c, vec3<f32>(0.0), vec3<f32>(1.0));
}

@fragment
fn fs_procedural(in: FsTriOut) -> @location(0) vec4<f32> {
    let preset = i32(round(proc_u.p0.x));
    let t = proc_u.p0.y;
    let scale = max(proc_u.p0.z, 0.05);
    let detail = clamp(proc_u.p0.w, 0.0, 1.0);
    let contrast = clamp(proc_u.p1.x, 0.0, 4.0);
    let seed = proc_u.p1.y;
    let intensity = clamp(proc_u.p1.z, 0.0, 2.0);
    let is_hdr = proc_u.p1.w > 0.5;
    let aspect = max(proc_u.viewport.z, 0.1);

    let ca = select(proc_u.color_a.rgb, srgb_to_linear(proc_u.color_a.rgb), is_hdr);
    let cb = select(proc_u.color_b.rgb, srgb_to_linear(proc_u.color_b.rgb), is_hdr);
    let cc = select(proc_u.color_c.rgb, srgb_to_linear(proc_u.color_c.rgb), is_hdr);

    let p = (in.uv - vec2<f32>(0.5)) * vec2<f32>(aspect, 1.0) * (2.6 * scale);
    var col = ca;

    if (preset == 0) {
        // 0: Liquid Metal (domain-warped molten chrome with analytic specular reflections)
        let w1 = proc_fbm4(p + vec2<f32>(t * 0.24, -t * 0.18), seed, detail);
        let w2 = proc_fbm4(p + vec2<f32>(w1 * 1.8 - t * 0.15, w1 * 1.4 + t * 0.21), seed + 19.0, detail);
        let eps = 0.035;
        let hx = proc_fbm4(p + vec2<f32>(eps, 0.0) + vec2<f32>(w1 * 1.8 - t * 0.15, w1 * 1.4 + t * 0.21), seed + 19.0, detail);
        let hy = proc_fbm4(p + vec2<f32>(0.0, eps) + vec2<f32>(w1 * 1.8 - t * 0.15, w1 * 1.4 + t * 0.21), seed + 19.0, detail);
        let n = normalize(vec3<f32>((w2 - hx) * 6.5, (w2 - hy) * 6.5, 0.42));
        let l1 = normalize(vec3<f32>(cos(t * 0.35), sin(t * 0.27), 0.78));
        let spec = pow(max(dot(n, normalize(l1 + vec3<f32>(0.0, 0.0, 1.0))), 0.0), mix(10.0, 32.0, detail));
        let ridge = smoothstep(0.22, 0.85, w2);
        let fresnel = pow(1.0 - max(n.z, 0.0), 2.5);
        col = mix(ca, cb, ridge);
        col = mix(col, cc, clamp((spec * 0.85 + fresnel * 0.45) * intensity, 0.0, 1.5));
    } else if (preset == 1) {
        // 1: Optical Caustics (multi-wave refractive caustic filaments with RGB dispersion)
        var cr = 0.0;
        var cg = 0.0;
        var cb_val = 0.0;
        for (var k = 0; k < 4; k = k + 1) {
            let ang = f32(k) * 1.24 + seed * 0.71;
            let dir = vec2<f32>(cos(ang), sin(ang));
            let freq = 2.4 + f32(k) * (1.15 + detail * 0.9);
            let phase = t * (0.85 + f32(k) * 0.25);
            let pr = dot(p + vec2<f32>(0.025, 0.0), dir) * freq + sin(dot(p.yx, dir) * 1.7 + phase);
            let pg = dot(p, dir) * freq + sin(dot(p.yx, dir) * 1.7 + phase);
            let pb = dot(p - vec2<f32>(0.025, 0.0), dir) * freq + sin(dot(p.yx, dir) * 1.7 + phase);
            cr += abs(sin(pr + phase));
            cg += abs(sin(pg + phase));
            cb_val += abs(sin(pb + phase));
        }
        let fil = vec3<f32>(
            pow(clamp(1.0 - cr * 0.25, 0.0, 1.0), 3.0),
            pow(clamp(1.0 - cg * 0.25, 0.0, 1.0), 3.0),
            pow(clamp(1.0 - cb_val * 0.25, 0.0, 1.0), 3.0),
        );
        let base_grad = mix(ca, cb, clamp(in.uv.y * 0.7 + 0.15, 0.0, 1.0));
        col = base_grad + fil * cc * (1.45 * intensity);
    } else if (preset == 2) {
        // 2: Kinetic Halftone (aspect-true animated dot matrix modulated by wave field)
        let rot = 0.28 + 0.06 * sin(t * 0.4);
        let cr = cos(rot);
        let sr = sin(rot);
        let pr = vec2<f32>(p.x * cr - p.y * sr, p.x * sr + p.y * cr);
        let grid_freq = mix(6.0, 14.0, detail);
        let cell_id = floor(pr * grid_freq);
        let cell_uv = fract(pr * grid_freq) - vec2<f32>(0.5);
        let field = 0.5
            + 0.28 * sin(cell_id.x * 0.35 + t * 1.6 + seed)
            + 0.22 * cos(cell_id.y * 0.42 - t * 1.2 + proc_noise(cell_id * 0.12, seed) * 3.14);
        let dot_r = clamp(field * 0.48 * intensity, 0.05, 0.48);
        let dist = length(cell_uv);
        let mask = 1.0 - smoothstep(dot_r - 0.06, dot_r + 0.06, dist);
        let ink = mix(cb, cc, smoothstep(0.45, 0.92, field));
        col = mix(ca, ink, mask);
    } else if (preset == 3) {
        // 3: Volumetric Haze (layered parallax atmospheric fog + diagonal light shaft)
        let n1 = proc_fbm4(p * 0.75 + vec2<f32>(t * 0.12, -t * 0.05), seed, detail);
        let n2 = proc_fbm4(p * 1.45 + vec2<f32>(-t * 0.09, t * 0.07), seed + 37.0, detail);
        let fog = clamp(n1 * 0.62 + n2 * 0.38, 0.0, 1.0);
        let shaft_axis = dot(in.uv - vec2<f32>(0.32 + 0.08 * sin(t * 0.3), 0.15), vec2<f32>(0.82, -0.57));
        let shaft = exp(-(shaft_axis * shaft_axis) / 0.14) * smoothstep(1.15, 0.0, in.uv.y);
        col = mix(ca, cb, smoothstep(0.18, 0.84, fog));
        col += cc * (shaft * (0.35 + 0.65 * fog) * 0.85 * intensity);
    } else {
        // 4: Chromatic Ribbon (4 layered iridescent silk ribbons with spectral phase shift)
        col = mix(ca, cb * 0.45, clamp(in.uv.y, 0.0, 1.0));
        for (var r = 0; r < 4; r = r + 1) {
            let rf = f32(r);
            let freq = (1.4 + rf * 0.55) * scale;
            let speed_r = t * (0.75 + rf * 0.22);
            let y_center = 0.24 + rf * 0.17
                + 0.14 * sin(in.uv.x * freq * 3.14159 + speed_r + seed + rf * 1.3)
                + 0.06 * detail * cos(in.uv.x * freq * 6.28318 - speed_r * 1.4);
            let dy = in.uv.y - y_center;
            let width_r = mix(0.055, 0.025, detail) + 0.015 * sin(in.uv.x * 4.0 + speed_r);
            let env_r = exp(-(dy * dy) / max(width_r * width_r, 0.0004));
            let phase = in.uv.x * 4.2 + speed_r * 0.8 + rf * 1.4;
            let spectral = 0.5 + 0.5 * vec3<f32>(sin(phase), sin(phase + 2.094), sin(phase + 4.188));
            let rib_col = mix(cb, cc, rf / 3.0) * (0.55 + 0.75 * spectral);
            col += rib_col * env_r * (0.55 * intensity);
        }
    }

    col = proc_apply_contrast(col, contrast, is_hdr);
    return vec4<f32>(col, 1.0);
}

// ============================================================================
// 11. Monocular Depth Cut Occlusion & Depth-Driven DOF
// ============================================================================

struct DepthCutUniforms {
    /// x = z_threshold (0..1), y = feather (0..1), z = invert (0 or 1), w = dof_from_depth (0..1)
    params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> dc_u: DepthCutUniforms;
@group(0) @binding(1) var dc_src: texture_2d<f32>;
@group(0) @binding(2) var dc_blur: texture_2d<f32>;
@group(0) @binding(3) var dc_depth: texture_2d<f32>;
@group(0) @binding(4) var dc_sampler: sampler;

@fragment
fn fs_depth_cut(in: FsTriOut) -> @location(0) vec4<f32> {
    let depth = textureSampleLevel(dc_depth, dc_sampler, in.uv, 0.0).r;
    let z_thresh = clamp(dc_u.params.x, 0.0, 1.0);
    let half_f = max(dc_u.params.y * 0.5, 0.002);
    // depth = 0.0 is near foreground (occludes layer); depth = 1.0 is far background (shows layer).
    var vis = smoothstep(z_thresh - half_f, z_thresh + half_f, depth);
    if (dc_u.params.z > 0.5) {
        vis = 1.0 - vis;
    }
    let sharp = textureSampleLevel(dc_src, dc_sampler, in.uv, 0.0);
    var col = sharp;
    if (dc_u.params.w > 0.001) {
        let blurred = textureSampleLevel(dc_blur, dc_sampler, in.uv, 0.0);
        let coc = clamp(abs(depth - z_thresh) * 2.2 * dc_u.params.w, 0.0, 1.0);
        col = mix(sharp, blurred, coc);
    }
    return col * vis;
}
