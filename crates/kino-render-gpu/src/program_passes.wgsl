// Helper passes for GPU programs: smaller copies of a layer, and its distance field.
struct PassFrame {
    // width, height, jump distance, scene units per cell
    grid: vec4f,
}
@group(0) @binding(0) var<uniform> u: PassFrame;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var src: texture_2d<f32>;

@vertex
fn vs_pass(@builtin(vertex_index) v: u32) -> @builtin(position) vec4f {
    return vec4f(f32((v << 1u) & 2u) * 2.0 - 1.0, 1.0 - f32(v & 2u) * 2.0, 0.0, 1.0);
}
@fragment
fn fs_half(@builtin(position) at: vec4f) -> @location(0) vec4f {
    return textureSampleLevel(src, samp, at.xy / u.grid.xy, 0.0);
}
// How much of each cell of a coarser grid a picture covers.
@fragment
fn fs_ink(@builtin(position) at: vec4f) -> @location(0) vec4f {
    var sum = 0.0;
    for (var i = 0; i < 4; i++) {
        let side = vec2f(f32(i % 2), f32(i / 2)) * 0.5 - 0.25;
        sum += textureSampleLevel(src, samp, (at.xy + side) / u.grid.xy, 0.0).a;
    }
    return vec4f(sum * 0.25, 0.0, 0.0, 1.0);
}
// rg: the nearest solid cell, ba: the nearest empty cell, -1 when none is known yet
@fragment
fn fs_edge_start(@builtin(position) at: vec4f) -> @location(0) vec4f {
    let a = textureSampleLevel(src, samp, at.xy / u.grid.xy, 0.0).a;
    return select(vec4f(-1.0, -1.0, at.xy), vec4f(at.xy, -1.0, -1.0), a > 0.5);
}
@fragment
fn fs_edge_jump(@builtin(position) at: vec4f) -> @location(0) vec4f {
    var best = vec4f(-1.0);
    var near = vec2f(1e12);
    let top = vec2i(u.grid.xy) - 1;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let cell = clamp(vec2i(at.xy) + vec2i(x, y) * i32(u.grid.z), vec2i(0), top);
            let seen = textureLoad(src, cell, 0);
            let solid = distance(seen.xy, at.xy);
            let empty = distance(seen.zw, at.xy);
            if (seen.x >= 0.0 && solid < near.x) { near.x = solid; best = vec4f(seen.xy, best.zw); }
            if (seen.z >= 0.0 && empty < near.y) { near.y = empty; best = vec4f(best.xy, seen.zw); }
        }
    }
    return best;
}
@fragment
fn fs_edge_done(@builtin(position) at: vec4f) -> @location(0) vec4f {
    let seen = textureLoad(src, vec2i(at.xy), 0);
    var d = 10000.0;
    if (seen.x >= 0.0) { d = distance(seen.xy, at.xy) - 0.5; }
    if (seen.z >= 0.0 && distance(seen.zw, at.xy) > 0.0) { d = 0.5 - distance(seen.zw, at.xy); }
    if (seen.z < 0.0) { d = -10000.0; }
    return vec4f(d * u.grid.w, 0.0, 0.0, 1.0);
}
