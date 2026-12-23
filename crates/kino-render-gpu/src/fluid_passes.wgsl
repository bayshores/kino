// Makes a moving liquid keep its volume: it swirls where it turns, goes around walls and never
// piles up. Velocity is in scene units a second along the canvas; the fourth number is the wall.
@group(0) @binding(0) var<uniform> settings: vec4f; // swirl, seconds a step
@group(0) @binding(1) var moving: texture_2d<f32>;
@group(0) @binding(2) var other: texture_2d<f32>;
@group(0) @binding(3) var out_moving: texture_storage_2d<rgba16float, write>;
@group(0) @binding(4) var out_two: texture_storage_2d<rg32float, write>;
@group(0) @binding(5) var out_one: texture_storage_2d<r32float, write>;

fn hold(t: texture_2d<f32>, at: vec2i) -> vec4f {
    return textureLoad(t, clamp(at, vec2i(0), vec2i(textureDimensions(t)) - 1), 0);
}
// Nothing presses back at the canvas edge, so a liquid can leave it; a wall presses back with all
// of it. `cs_spread` counts what leaves in exactly these terms: when the two disagree at an edge,
// every step adds speed there.
fn press(at: vec2i, own: f32) -> f32 {
    let size = vec2i(textureDimensions(other));
    if (any(at < vec2i(0)) || any(at >= size)) { return -own; }
    let cell = textureLoad(other, at, 0).x;
    let wall = textureLoad(moving, at, 0).y;
    return mix(cell, own, clamp(wall, 0.0, 1.0));
}
fn turning(at: vec2i) -> f32 {
    let x = hold(moving, at + vec2i(1, 0)).y - hold(moving, at - vec2i(1, 0)).y;
    let y = hold(moving, at + vec2i(0, 1)).x - hold(moving, at - vec2i(0, 1)).x;
    return (x - y) * 0.5;
}

// Small swirls fade as a grid moves them; this feeds them back.
@compute @workgroup_size(8, 8)
fn cs_swirl(@builtin(global_invocation_id) id: vec3u) {
    let at = vec2i(id.xy);
    if (any(id.xy >= textureDimensions(moving))) { return; }
    var v = textureLoad(moving, at, 0);
    let x = vec2i(1, 0);
    let y = vec2i(0, 1);
    let rise = vec2f(abs(turning(at + x)) - abs(turning(at - x)), abs(turning(at + y)) - abs(turning(at - y)));
    let steep = length(rise);
    // Not beside the canvas edge: there is no liquid past it to turn against.
    let edge = min(at, vec2i(textureDimensions(moving)) - 1 - at);
    if (steep > 1e-4 && min(edge.x, edge.y) > 3) {
        let n = rise / (steep + 0.1 * abs(turning(at)));
        // units a second, over cells: the push a turning cell gives its rim
        let push = vec2f(n.y, -n.x) * turning(at) * settings.x;
        v = vec4f(v.xy + push * min(settings.y * 60.0, 1.0), v.zw);
    }
    textureStore(out_moving, at, vec4f(v.xy * (1.0 - clamp(v.w, 0.0, 1.0)), 0.0, v.w));
}

fn beside(at: vec2i, own: vec2f) -> vec2f {
    let v = hold(moving, at);
    return mix(v.xy, -own, clamp(v.w, 0.0, 1.0));
}

// How much more leaves each cell than enters it, and the wall.
@compute @workgroup_size(8, 8)
fn cs_spread(@builtin(global_invocation_id) id: vec3u) {
    let at = vec2i(id.xy);
    if (any(id.xy >= textureDimensions(moving))) { return; }
    let own = textureLoad(moving, at, 0);
    let r = beside(at + vec2i(1, 0), own.xy).x;
    let l = beside(at - vec2i(1, 0), own.xy).x;
    let b = beside(at + vec2i(0, 1), own.xy).y;
    let t = beside(at - vec2i(0, 1), own.xy).y;
    let open = 1.0 - clamp(own.w, 0.0, 1.0);
    textureStore(out_two, at, vec4f((r - l + b - t) * 0.5 * open, own.w, 0.0, 0.0));
}

@compute @workgroup_size(8, 8)
fn cs_half(@builtin(global_invocation_id) id: vec3u) {
    let size = textureDimensions(moving);
    if (any(id.xy >= textureDimensions(out_two))) { return; }
    var spread = 0.0;
    var wall = 0.0;
    var seen = 0.0;
    for (var i = 0u; i < 4u; i++) {
        let at = id.xy * 2u + vec2u(i & 1u, i >> 1u);
        if (any(at >= size)) { continue; }
        let cell = textureLoad(moving, at, 0).xy;
        spread += cell.x;
        wall += cell.y;
        seen += 1.0;
    }
    // A cell twice as wide counts its slopes over twice the way: four times the sum's average.
    textureStore(out_two, id.xy, vec4f(spread * 4.0 / seen, wall / seen, 0.0, 0.0));
}

fn inside(at: vec2i, own: f32) -> f32 {
    if (any(at < vec2i(0)) || any(at >= vec2i(textureDimensions(other)))) { return -own; }
    return textureLoad(other, at, 0).x;
}

// The pressure of a coarser grid, as the first guess on this one.
@compute @workgroup_size(8, 8)
fn cs_guess(@builtin(global_invocation_id) id: vec3u) {
    if (any(id.xy >= textureDimensions(out_one))) { return; }
    let p = (vec2f(id.xy) + 0.5) * 0.5 - 0.5;
    let i = vec2i(floor(p));
    let f = p - floor(p);
    let near = hold(other, vec2i(round(p))).x;
    let top = mix(inside(i, near), inside(i + vec2i(1, 0), near), f.x);
    let low = mix(inside(i + vec2i(0, 1), near), inside(i + vec2i(1, 1), near), f.x);
    textureStore(out_one, id.xy, vec4f(mix(top, low, f.y), 0.0, 0.0, 0.0));
}

@compute @workgroup_size(8, 8)
fn cs_press(@builtin(global_invocation_id) id: vec3u) {
    let at = vec2i(id.xy);
    if (any(id.xy >= textureDimensions(moving))) { return; }
    let own = textureLoad(other, at, 0).x;
    let around = press(at + vec2i(1, 0), own) + press(at - vec2i(1, 0), own)
        + press(at + vec2i(0, 1), own) + press(at - vec2i(0, 1), own);
    let next = (around - textureLoad(moving, at, 0).x) * 0.25;
    textureStore(out_one, at, vec4f(mix(own, next, 0.9), 0.0, 0.0, 0.0));
}

@vertex
fn vs_full(@builtin(vertex_index) v: u32) -> @builtin(position) vec4f {
    return vec4f(f32((v << 1u) & 2u) * 2.0 - 1.0, 1.0 - f32(v & 2u) * 2.0, 0.0, 1.0);
}
@group(0) @binding(6) var swirled: texture_2d<f32>;

// Takes out the part of the motion that would squeeze or stretch the liquid.
@fragment
fn fs_done(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let at = vec2i(pos.xy);
    let v = textureLoad(swirled, at, 0);
    let own = textureLoad(other, at, 0).x;
    let slope = vec2f(press(at + vec2i(1, 0), own) - press(at - vec2i(1, 0), own),
                      press(at + vec2i(0, 1), own) - press(at - vec2i(0, 1), own)) * 0.5;
    let speed = clamp(v.xy - slope, vec2f(-2e4), vec2f(2e4));
    return vec4f(speed * (1.0 - clamp(v.w, 0.0, 1.0)), 0.0, v.w);
}
