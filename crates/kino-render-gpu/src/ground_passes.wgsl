// What a layer leaves on the one it stands on (its shadow, its reflection), and the blur of a card
// that runs away from the lens. The picture is always the size of the canvas.

struct Ground {
    // From the card's own pixels to the canvas (0..1, w) and back.
    to_canvas: mat3x3<f32>,
    to_card: mat3x3<f32>,
    // Height above the ground, or depth, of the point a canvas point shows: dot(top)/dot(under).
    top: vec4<f32>,
    under: vec4<f32>,
    // Color of the shadow, and how strong the pass is.
    tint: vec4<f32>,
    // The canvas in pixels, the card in its own.
    size: vec4<f32>,
    // Card pixels per scene pixel along each side, how far the edge spreads for each pixel of
    // height, and 1 to keep inside the card's box.
    spread: vec4<f32>,
    // Depth in focus, blur in canvas pixels for a point out of focus by its whole depth, the most
    // blur, and the least depth.
    lens: vec4<f32>,
}

@group(0) @binding(0) var<uniform> ground: Ground;
@group(0) @binding(1) var smooth_sampler: sampler;
@group(0) @binding(2) var picture: texture_2d<f32>;

struct Seen {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_ground(@builtin(vertex_index) i: u32) -> Seen {
    let at = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return Seen(vec4<f32>(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0, 0.0, 1.0), at);
}

const TAPS: u32 = 40u;

// Points spread evenly over a round spot, from its middle out.
fn spot(i: u32) -> vec2<f32> {
    let far = sqrt((f32(i) + 0.5) / f32(TAPS));
    let turn = f32(i) * 2.3999632;
    return far * vec2<f32>(cos(turn), sin(turn));
}

fn on_canvas(card: vec2<f32>) -> vec3<f32> {
    return ground.to_canvas * vec3<f32>(card, 1.0);
}

// Reads the picture `px` canvas pixels away, out of a copy as coarse as the gaps between points.
fn taken(uv: vec2<f32>, away: vec2<f32>) -> vec4<f32> {
    let px = length(away * ground.size.xy);
    let level = max(log2(max(px * 0.3, 1.0)), 0.0);
    return textureSampleLevel(picture, smooth_sampler, uv + away, level);
}

fn measure(uv: vec2<f32>) -> f32 {
    let p = vec3<f32>(uv, 1.0);
    let under = dot(ground.under.xyz, p);
    if abs(under) < 1e-12 {
        return 0.0;
    }
    return dot(ground.top.xyz, p) / under;
}

struct Spot {
    card: vec2<f32>,
    share: f32,
}

// The point of the ground a canvas point shows; share 0 where it shows none.
fn ground_at(uv: vec2<f32>) -> Spot {
    let p = ground.to_card * vec3<f32>(uv, 1.0);
    if abs(p.z) < 1e-12 {
        return Spot(vec2<f32>(0.0), 0.0);
    }
    let card = p.xy / p.z;
    if on_canvas(card).z <= 0.0 {
        return Spot(card, 0.0);
    }
    if ground.spread.w > 0.5 && (any(card < vec2<f32>(0.0)) || any(card > ground.size.zw)) {
        return Spot(card, 0.0);
    }
    return Spot(card, 1.0);
}

@fragment
fn fs_shadow(in: Seen) -> @location(0) vec4<f32> {
    let here = ground_at(in.uv);
    if here.share == 0.0 {
        return vec4<f32>(0.0);
    }
    let reach = max(measure(in.uv), 0.0) * ground.spread.z;
    var cover = 0.0;
    for (var i = 0u; i < TAPS; i++) {
        let to = on_canvas(here.card + spot(i) * reach * ground.spread.xy);
        if to.z > 0.0 {
            cover += taken(in.uv, to.xy / to.z - in.uv).a;
        }
    }
    let dark = cover / f32(TAPS) * ground.tint.a;
    return vec4<f32>(ground.tint.rgb * dark, dark);
}

fn blurred(uv: vec2<f32>, px: f32) -> vec4<f32> {
    if px < 0.35 {
        return textureSampleLevel(picture, smooth_sampler, uv, 0.0);
    }
    var sum = vec4<f32>(0.0);
    for (var i = 0u; i < TAPS; i++) {
        sum += taken(uv, spot(i) * px / ground.size.xy);
    }
    return sum / f32(TAPS);
}

@fragment
fn fs_mirror(in: Seen) -> @location(0) vec4<f32> {
    let here = ground_at(in.uv);
    if here.share == 0.0 {
        return vec4<f32>(0.0);
    }
    let one = on_canvas(here.card + vec2<f32>(ground.spread.x, 0.0));
    let unit = length((one.xy / max(one.z, 1e-6) - in.uv) * ground.size.xy);
    let px = min(max(measure(in.uv), 0.0) * ground.spread.z * unit, 0.25 * ground.size.y);
    return blurred(in.uv, px) * ground.tint.a;
}

@fragment
fn fs_lens(in: Seen) -> @location(0) vec4<f32> {
    let depth = measure(in.uv);
    var off = 1.0;
    // Past the horizon the depth turns over: everything there is as far as can be.
    if depth > 0.0 {
        let far = max(depth, ground.lens.w);
        off = abs(far - ground.lens.x) / far;
    }
    let sigma = min(off * ground.lens.y, ground.lens.z);
    return blurred(in.uv, sigma * 2.0);
}
