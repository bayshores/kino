// Hides a flat layer behind what is nearer in a drawn place.
struct Hide {
    eye: vec4f,
    right: vec4f,
    down: vec4f,
    ahead: vec4f,
    corner: vec4f,
    facing: vec4f,
    // the canvas in pixels, and pixels for one scene pixel
    size: vec4f,
}
@group(0) @binding(0) var<uniform> u: Hide;
@group(0) @binding(1) var depth: texture_2d<f32>;
@group(0) @binding(2) var kept: texture_2d<f32>;

@vertex
fn vs_hide(@builtin(vertex_index) v: u32) -> @builtin(position) vec4f {
    return vec4f(f32((v << 1u) & 2u) * 2.0 - 1.0, 1.0 - f32(v & 2u) * 2.0, 0.0, 1.0);
}
// How much of this pixel the place hides: compared at the pixels around it too, for a soft edge.
fn hidden(at: vec2f) -> f32 {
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
