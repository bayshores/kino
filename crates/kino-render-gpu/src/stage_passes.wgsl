// Focus and shutter for programs that draw in 3D: full-frame passes over what they drew.
// Every color is premultiplied. A blur picture holds pixels of blur (above 0 nearer than the
// focus) times how sure it is, and how sure: 0 where nothing is drawn.

struct Pass {
    // the widest blur, tile side (both in pixels), share of one draw, 1 when light is added
    knobs: vec4f,
}
@group(0) @binding(0) var<uniform> u: Pass;
@group(0) @binding(2) var color: texture_2d<f32>;
@group(0) @binding(3) var blur: texture_2d<f32>;
@group(0) @binding(4) var small_color: texture_2d<f32>;
@group(0) @binding(5) var small_blur: texture_2d<f32>;
@group(0) @binding(6) var tiles: texture_2d<f32>;
@group(2) @binding(0) var map: texture_depth_2d;
@group(1) @binding(0) var samples: texture_multisampled_2d<f32>;

@vertex
fn vs_pass(@builtin(vertex_index) v: u32) -> @builtin(position) vec4f {
    return vec4f(f32(v & 1u) * 4.0 - 1.0, f32(v >> 1u) * 4.0 - 1.0, 0.0, 1.0);
}

// The nearest thing in a pixel decides how it blurs: an average of two depths is neither.
@fragment
fn fs_nearest(@builtin(position) at: vec4f) -> @location(0) vec4f {
    var best = vec2f(-1e4, 0.0);
    for (var i = 0; i < 4; i++) {
        let s = textureLoad(samples, vec2i(at.xy), i).xy;
        if (s.y > 0.05 && s.x / s.y > best.x) { best = vec2f(s.x / s.y, 1.0); }
    }
    return vec4f(best.x * best.y, best.y, 0.0, 0.0);
}

// The highest thing (the smallest depth) in each part of the shadow map, then in the parts around
// it, which is kept as the map's fifth level.
@fragment
fn fs_tops(@builtin(position) at: vec4f) -> @location(0) vec4f {
    let start = vec2i(at.xy) * PART;
    var low = 1.0;
    for (var i = 0; i < PART * PART; i++) {
        low = min(low, textureLoad(map, start + vec2i(i % PART, i / PART), 0));
    }
    return vec4f(low);
}
const PART = 16;
@fragment
fn fs_tops_around(@builtin(position) at: vec4f) -> @builtin(frag_depth) f32 {
    let last = vec2i(textureDimensions(color)) - 1;
    let reach = i32(u.knobs.x);
    var low = 1.0;
    for (var y = -reach; y <= reach; y++) {
        for (var x = -reach; x <= reach; x++) {
            low = min(low, textureLoad(color, clamp(vec2i(at.xy) + vec2i(x, y), vec2i(0), last), 0).x);
        }
    }
    return low;
}

// One draw of a frame whose shutter is open for several.
@fragment
fn fs_share(@builtin(position) at: vec4f) -> @location(0) vec4f {
    return textureLoad(color, vec2i(at.xy), 0) * u.knobs.z;
}

// The finished average.
@fragment
fn fs_show(@builtin(position) at: vec4f) -> @location(0) vec4f {
    return textureLoad(color, vec2i(at.xy), 0);
}

struct Small {
    @location(0) color: vec4f,
    @location(1) blur: vec4f,
}
// Half the size, where blurry pixels count and sharp ones hardly do, so nothing sharp leaks out.
@fragment
fn fs_small(@builtin(position) at: vec4f) -> Small {
    let last = vec2i(textureDimensions(color)) - 1;
    let start = vec2i(at.xy) * 2;
    var sum = vec4f(0.0);
    var total = 0.0;
    var size = 0.0;
    var sure = 0.0;
    for (var i = 0; i < 4; i++) {
        let p = min(start + vec2i(i & 1, i >> 1), last);
        let b = textureLoad(blur, p, 0).xy;
        let here = b.y > 0.05;
        let own = select(0.0, b.x / max(b.y, 0.05), here);
        let w = select(1.0, 0.02 + 0.98 * smoothstep(0.5, 2.0, abs(own)), here);
        sum += textureLoad(color, p, 0) * w;
        total += w;
        if (here) { size += own * w; sure += w; }
    }
    return Small(sum / total, vec4f(select(0.0, size / max(sure, 1e-4), sure > 0.0), select(0.0, 1.0, sure > 0.0), 0.0, 0.0));
}

// The widest blur in each tile, then in the tiles around it.
@fragment
fn fs_tile(@builtin(position) at: vec4f) -> @location(0) vec4f {
    let side = i32(u.knobs.y) / 2;
    let start = vec2i(at.xy) * side;
    let size = vec2i(textureDimensions(small_blur));
    var most = 0.0;
    for (var y = start.y; y < min(start.y + side, size.y); y++) {
        for (var x = start.x; x < min(start.x + side, size.x); x++) {
            most = max(most, abs(textureLoad(small_blur, vec2i(x, y), 0).x));
        }
    }
    return vec4f(most);
}
@fragment
fn fs_around(@builtin(position) at: vec4f) -> @location(0) vec4f {
    let last = vec2i(textureDimensions(color)) - 1;
    var most = 0.0;
    for (var i = 0; i < 9; i++) {
        most = max(most, textureLoad(color, clamp(vec2i(at.xy) + vec2i(i % 3, i / 3) - 1, vec2i(0), last), 0).x);
    }
    return vec4f(most);
}

struct Tap {
    color: vec4f,
    blur: f32,
    // something is drawn there
    here: bool,
}
fn tap(at: vec2f, fine: bool) -> Tap {
    // Whole pixels, not a mix of four: beside a sharp edge a mix holds its color too.
    let p = vec2i(clamp(at, vec2f(0.0), vec2f(textureDimensions(color)) - 1.0));
    if (fine) {
        let b = textureLoad(blur, p, 0).xy;
        return Tap(textureLoad(color, p, 0), b.x / max(b.y, 0.05), b.y > 0.05);
    }
    let b = textureLoad(small_blur, p / 2, 0).xy;
    return Tap(textureLoad(small_color, p / 2, 0), b.x, b.y > 0.05);
}

// Each pixel takes an even share of what is as deep as itself or deeper, inside its own blur;
// over that lies whatever is nearer and blurs wide enough to reach it. Something sharp takes
// nothing from behind it, so its edge stays clean.
@fragment
fn fs_gather(@builtin(position) at: vec4f) -> @location(0) vec4f {
    let px = vec2i(at.xy);
    let own = textureLoad(color, px, 0);
    let reach = textureLoad(tiles, px / i32(u.knobs.y), 0).x;
    if (reach < 0.6) { return own; }
    let b = textureLoad(blur, px, 0).xy;
    let here = b.y > 0.05;
    let mine = select(-1e4, b.x / max(b.y, 0.05), here);
    let radius = select(0.0, abs(mine), here);
    let first = 6.2831853 * fract(52.9829189 * fract(dot(floor(at.xy), vec2f(0.06711056, 0.00583715))));

    var base = own;
    if (radius > 0.6) {
        var total = 1.0;
        // A small blur needs fewer looks.
        let many = i32(clamp(8.0 + 3.0 * radius, 12.0, 40.0));
        for (var i = 0; i < many; i++) {
            let a = first + f32(i) * 2.39996323;
            let t = tap(at.xy + vec2f(cos(a), sin(a)) * sqrt((f32(i) + 0.5) / f32(many)) * radius, radius < 4.0);
            let w = select(1.0, 1.0 - smoothstep(1.0, 3.0, t.blur - mine), t.here);
            base += t.color * w;
            total += w;
        }
        // Hardly blurred, a pixel keeps itself: a few taps a pixel wide only make edges rough.
        base = mix(own, base / total, smoothstep(0.6, 1.6, radius));
    }
    var near = vec4f(0.0);
    var cover = 0.0;
    let many = i32(clamp(10.0 + 5.0 * reach, 14.0, 64.0));
    for (var i = 0; i < many; i++) {
        let a = first + f32(i) * 2.39996323;
        // Closer together near the middle, where every blur reaches; each counts for its own area.
        let along = (f32(i) + 0.5) / f32(many);
        let root = sqrt(along);
        let far = root * sqrt(root) * reach;
        let t = tap(at.xy + vec2f(cos(a), sin(a)) * far, reach < 4.0);
        if (!t.here || t.blur - mine <= 1.0) { continue; }
        let wide = max(abs(t.blur), 0.6);
        let w = smoothstep(1.0, 3.0, t.blur - mine) * clamp(wide - far + 0.5, 0.0, 1.0) * 1.5 * root * reach * reach / (f32(many) * wide * wide);
        near += t.color * w;
        cover += w;
    }
    near /= max(cover, 1.0);
    var out = near + base * (1.0 - near.a);
    // Light adds up instead of covering what is behind it.
    if (u.knobs.w > 0.5) { out = vec4f(near.rgb + base.rgb, out.a); }
    return out;
}
