// Hides a flat layer behind what is nearer in a drawn place.
struct Hide {
    eye: vec4f,
    right: vec4f,
    down: vec4f,
    ahead: vec4f,
    corner: vec4f,
    facing: vec4f,
    // the canvas in pixels, pixels for one scene pixel, and how many places each pixel looks at
    size: vec4f,
    // as `lens` in world_lens.wgsl; no blur at all when its second number is 0
    lens: vec4f,
    // a turn for the places looked at
    turn: vec4f,
}
@group(0) @binding(0) var<uniform> u: Hide;
@group(0) @binding(1) var depth: texture_2d<f32>;
@group(0) @binding(2) var kept: texture_2d<f32>;

@vertex
fn vs_hide(@builtin(vertex_index) v: u32) -> @builtin(position) vec4f {
    return vec4f(f32((v << 1u) & 2u) * 2.0 - 1.0, 1.0 - f32(v & 2u) * 2.0, 0.0, 1.0);
}
// The place a pixel shows: how much nearer than the layer it is, 0 for not at all, how much of that
// is well before it and not just the ground at its feet, and the radius of its blur in pixels.
fn before(here: vec2i) -> vec3f {
    let place = textureLoad(depth, here, 0).w;
    if (place <= 0.0) { return vec3f(0.0); }
    let q = (vec2f(here) + 0.5 - u.size.xy * 0.5) / u.size.z;
    let dir = normalize(u.right.xyz * q.x + u.down.xyz * q.y + u.ahead.xyz * u.eye.w);
    let far = max(place * dot(dir, u.ahead.xyz), u.lens.z);
    let blur = 2.0 * min(abs(far - u.lens.x) / far * u.lens.y, u.lens.w) * u.size.z;
    let slant = dot(dir, u.facing.xyz);
    if (abs(slant) < 1e-6) { return vec3f(0.0, 0.0, blur); }
    let layer = dot(u.corner.xyz - u.eye.xyz, u.facing.xyz) / slant;
    if (layer <= place) { return vec3f(0.0, 0.0, blur); }
    return vec3f(1.0, clamp((layer - place) / (0.04 * layer) - 0.5, 0.0, 1.0), blur);
}
fn around(i: i32, count: i32, reach: f32) -> vec3f {
    let r = reach * sqrt((f32(i) + 0.5) / f32(count));
    let a = f32(i) * 2.3999632 + u.turn.x * 6.2831853;
    return vec3f(cos(a) * r, sin(a) * r, r);
}
// How much of this pixel the place hides. What is out of focus hides a layer as softly as it looks.
fn hidden(at: vec2f) -> f32 {
    let hard = cut(at);
    if (u.lens.y <= 0.0) { return hard; }
    let here = vec2i(at);
    let last = vec2i(u.size.xy) - 1;
    let own = before(here);
    let looks = i32(u.size.w);
    let first = looks * 3 / 8;
    var reach = 0.0;
    for (var i = 0; i < first; i++) {
        let one = before(clamp(here + vec2i(around(i, first, 2.0 * u.lens.w * u.size.z).xy), vec2i(0), last));
        reach = max(reach, one.z * one.y);
    }
    // What is seen at this pixel, thin where its disc looks past its edge.
    var inside = hard;
    if (hard > 0.0 && own.y > 0.0 && own.z > 0.75) {
        var share = 0.0;
        for (var i = 0; i < looks; i++) {
            let step = vec2i(round(around(i, looks, own.z).xy));
            share += before(clamp(here + step, vec2i(0), last)).x / f32(looks);
        }
        inside = hard * mix(1.0, share, own.y);
    }
    if (reach < 0.75) { return inside; }
    // What spreads over it from beside.
    let each = reach * reach / f32(looks);
    var over = 0.0;
    for (var i = 0; i < looks; i++) {
        let step = around(i, looks, reach);
        let one = before(clamp(here + vec2i(round(step.xy)), vec2i(0), last));
        over += one.y * clamp(one.z - step.z + 0.5, 0.0, 1.0) * each / max(one.z * one.z, each);
    }
    return max(inside, min(over, 1.0));
}
// The same with everything sharp: compared at the pixels around it too, for a soft edge.
fn cut(at: vec2f) -> f32 {
    let last = vec2i(u.size.xy) - 1;
    let away = dot(u.corner.xyz - u.eye.xyz, u.facing.xyz);
    var sum = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let here = clamp(vec2i(at) + vec2i(x, y), vec2i(0), last);
            let place = textureLoad(depth, here, 0).w;
            if (place <= 0.0) { continue; }
            let q = (vec2f(here) + 0.5 - u.size.xy * 0.5) / u.size.z;
            let dir = normalize(u.right.xyz * q.x + u.down.xyz * q.y + u.ahead.xyz * u.eye.w);
            let slant = dot(dir, u.facing.xyz);
            if (abs(slant) < 1e-6) { continue; }
            let layer = away / slant;
            if (layer <= 0.0) { continue; }
            // The width of one pixel there: what stands exactly on the ground is not cut.
            let wide = layer / (u.eye.w * u.size.z);
            sum += clamp((layer - place) / wide - 0.5, 0.0, 1.0) * f32((2 - abs(x)) * (2 - abs(y)));
        }
    }
    return sum / 16.0;
}
@fragment
fn fs_take(@builtin(position) at: vec4f) -> @location(0) vec4f {
    let h = hidden(at.xy);
    if (h <= 0.0) { discard; }
    return vec4f(0.0, 0.0, 0.0, h);
}
@fragment
fn fs_give(@builtin(position) at: vec4f) -> @location(0) vec4f {
    let h = hidden(at.xy);
    if (h <= 0.0) { discard; }
    return textureLoad(kept, vec2i(at.xy), 0) * h;
}
