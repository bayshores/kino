// Everything a kino program can call. `k_` names are kino's own; the plain names further down are
// thin wrappers. A program that defines one itself has its own beside kino's (see own.rs).

struct KinoFrame {
    // output width, height, 1/width, 1/height (pixels)
    res: vec4f,
    // the layer's width and height in scene units, how many seconds `paint`'s shutter is open, and
    // the scene second the program starts at
    box: vec4f,
    // its top edge and its left edge as canvas steps (0..1), as they are at its middle
    axes: vec4f,
    // how far its letters stick out of its box, across and down, in shares of the box; and how large
    // the canvas is beside the pictures in `k_around`
    reach: vec4f,
    // from uv to the canvas (0..1) and back, with perspective: a tilted layer keeps its own uv
    to_canvas: mat3x3f,
    to_local: mat3x3f,
    // seconds since the program started, progress 0..1, its length in seconds, step number
    clock: vec4f,
    // seed, output pixels per scene unit, 1 in a linear HDR scene, copies
    misc: vec4f,
    // dot columns, dot rows, camera distance in scene units, grid squares a side (or how many dots)
    shape: vec4f,
    // 1/state width, 1/state height, history frames, seconds between them
    field: vec4f,
    // bass, mids, treble, loudness
    sound: vec4f,
    // hit envelope, beat phase, bar phase, beat number
    pulse: vec4f,
    // eight bands from sub to air
    bands: array<vec4f, 2>,
    // seconds since the newest kept frame (in `fly` the side of a neighbor cell), which slot holds
    // it; seconds a step, a liquid's drag
    past: vec4f,
    // the same for each input
    in_canvas: array<mat3x3f, 8>,
    in_local: array<mat3x3f, 8>,
    params: array<vec4f, 32>,
    // of each picture read at other moments: its first place in the kept frames, how many it has
    // there, and which of them is the newest that is not later than now; then its layer in
    // `k_around`, counted from 1, or 0
    times: array<vec4f, 10>,
}

@group(0) @binding(0) var<uniform> k_u: KinoFrame;
@group(0) @binding(1) var k_samp: sampler;
@group(0) @binding(2) var k_layer: texture_2d<f32>;
@group(0) @binding(3) var k_behind: texture_2d<f32>;
@group(0) @binding(4) var k_was: texture_2d<f32>;
@group(0) @binding(5) var k_was2: texture_2d<f32>;
@group(0) @binding(6) var k_edge: texture_2d<f32>;
@group(0) @binding(7) var k_depth: texture_2d<f32>;
@group(0) @binding(8) var k_past: texture_2d_array<f32>;
@group(0) @binding(9) var k_in0: texture_2d<f32>;
@group(0) @binding(10) var k_in1: texture_2d<f32>;
@group(0) @binding(11) var k_in2: texture_2d<f32>;
@group(0) @binding(12) var k_in3: texture_2d<f32>;
@group(0) @binding(13) var k_now: texture_2d<f32>;
// how far each picture moved in one flow tick, as a canvas step: this layer's, then each input's
@group(0) @binding(14) var k_flow: texture_2d_array<f32>;
// the outgoing shot of a transition; the incoming one is k_layer
@group(0) @binding(15) var k_from: texture_2d<f32>;
// how much ink each part of a picture holds, one layer a picture, with halves down to one cell
@group(0) @binding(16) var k_ink_map: texture_2d_array<f32>;
// the program's lists: a row for each (where it starts, how many rows it has, where they are sorted
// by time), then the rows
@group(0) @binding(17) var<storage, read> k_rows: array<vec4f>;
@group(0) @binding(18) var k_in4: texture_2d<f32>;
@group(0) @binding(19) var k_in5: texture_2d<f32>;
@group(0) @binding(20) var k_in6: texture_2d<f32>;
@group(0) @binding(21) var k_in7: texture_2d<f32>;
// how far each spot is from the outline of each input
@group(0) @binding(22) var k_rims: texture_2d_array<f32>;
// pictures that go on past the canvas, drawn once more with what lies there around the same middle
@group(0) @binding(26) var k_around: texture_2d_array<f32>;

var<private> time: f32;
var<private> progress: f32;
var<private> duration: f32;
var<private> frame: f32;
var<private> seed: f32;
var<private> size: vec2f;
var<private> aspect: f32;
var<private> cell: vec2f;
var<private> bass: f32;
var<private> mids: f32;
var<private> treble: f32;
var<private> loud: f32;
var<private> hit: f32;
var<private> beat: f32;
var<private> bar: f32;
var<private> beats: f32;
var<private> copy: f32;
var<private> copies: f32;
var<private> normal: vec3f;
var<private> place: vec3f;
var<private> front: bool;
var<private> k_lod: f32;
// Touched where a program asks for a picture's motion, so kino measures only those (assemble.rs).
var<private> k_moves0: bool;
var<private> k_moves1: bool;
var<private> k_moves2: bool;
var<private> k_moves3: bool;
var<private> k_moves4: bool;
var<private> k_moves5: bool;
var<private> k_moves6: bool;
var<private> k_moves7: bool;
var<private> k_moves8: bool;
// The same for a picture's earlier and later frames: this layer's, each input's, the leaving shot's.
var<private> k_back0: bool;
var<private> k_back1: bool;
var<private> k_back2: bool;
var<private> k_back3: bool;
var<private> k_back4: bool;
var<private> k_back5: bool;
var<private> k_back6: bool;
var<private> k_back7: bool;
var<private> k_back8: bool;
var<private> k_back9: bool;
var<private> k_ahead0: bool;
var<private> k_ahead1: bool;
var<private> k_ahead2: bool;
var<private> k_ahead3: bool;
var<private> k_ahead4: bool;
var<private> k_ahead5: bool;
var<private> k_ahead6: bool;
var<private> k_ahead7: bool;
var<private> k_ahead8: bool;
var<private> k_ahead9: bool;
// And for a picture whose ink is looked up (`spot`).
var<private> k_ink0: bool;
var<private> k_ink1: bool;
var<private> k_ink2: bool;
var<private> k_ink3: bool;
var<private> k_ink4: bool;
var<private> k_ink5: bool;
var<private> k_ink6: bool;
var<private> k_ink7: bool;
var<private> k_ink8: bool;
var<private> k_ink9: bool;
// the inputs whose outline is read
var<private> k_rim1: bool;
var<private> k_rim2: bool;
var<private> k_rim3: bool;
var<private> k_rim4: bool;
var<private> k_rim5: bool;
var<private> k_rim6: bool;
var<private> k_rim7: bool;
var<private> k_rim8: bool;
// And where it asks for one band of the music.
var<private> k_band: bool;
// where the surface last read a picture
var<private> k_seen: vec2f;

struct Dot {
    // where in the layer it starts (0..1), its number, and four random numbers of its own
    home: vec2f,
    index: f32,
    id: f32,
    pick: vec3f,
    // the layer's color there
    color: vec4f,
    // scene units from the layer's middle: x right, y down, z toward the viewer
    pos: vec3f,
    // width in scene units, extra stretch, turn in radians about x, y, z
    size: f32,
    stretch: vec2f,
    turn: vec3f,
    // 0 square, 1 round, 2 a soft glow; 1 shows its own piece of the picture, 0 its flat color
    round: f32,
    image: f32,
    // how much of it shows, 0..1
    fade: f32,
    // how many dots there are; of text dots, which word and line it is in
    total: f32,
    word: f32,
    line: f32,
    // the size it starts with: a letter's ink, width and height in scene units
    wide: vec2f,
    // in a transition, whose picture it is: 0 the outgoing shot, 1 the incoming one, between a mix
    shot: f32,
    //+ fly
}

// Operations this pixel's loops ran so far; `guard.rs` counts them.
var<private> k_spent: u32;
fn k_begin() {
    time = k_u.clock.x;
    progress = k_u.clock.y;
    duration = k_u.clock.z;
    frame = k_u.clock.w;
    seed = k_u.misc.x;
    size = k_u.box.xy;
    aspect = size.x / size.y;
    cell = k_u.field.xy / max(vec2f(length(k_u.axes.xy), length(k_u.axes.zw)), vec2f(1e-6));
    bass = k_u.sound.x;
    mids = k_u.sound.y;
    treble = k_u.sound.z;
    loud = k_u.sound.w;
    hit = k_u.pulse.x;
    beat = k_u.pulse.y;
    bar = k_u.pulse.z;
    beats = k_u.pulse.w;
    copies = k_u.misc.w;
    normal = vec3f(0.0, 0.0, 1.0);
    front = true;
    k_params();
}

// A place through a perspective; what lies behind the viewer lands far outside.
fn k_through(m: mat3x3f, at: vec2f) -> vec2f {
    let h = m * vec3f(at, 1.0);
    if (h.z <= 1e-5) { return vec2f(-1e3); }
    return h.xy / h.z;
}
fn k_canvas(uv: vec2f) -> vec2f { return k_through(k_u.to_canvas, uv); }
fn k_local(c: vec2f) -> vec2f { return k_through(k_u.to_local, c); }
fn k_canvas_in(i: i32, uv: vec2f) -> vec2f { return k_through(k_u.in_canvas[i], uv); }
// Motion at a place on the canvas, as uv of this layer's box, or of input i's box.
fn k_rim(n: i32, c: vec2f) -> f32 { return textureSampleLevel(k_rims, k_samp, clamp(c, vec2f(0.0), vec2f(1.0)), n, 0.0).x; }
// The outline of an input fitted to this layer, in this layer's own scene pixels.
fn k_rim_fit(n: i32, uv: vec2f) -> f32 {
    let start = k_canvas_in(n, vec2f(0.0, 0.5));
    let wide = length((k_canvas_in(n, vec2f(1.0, 0.5)) - start) * k_u.res.xy) / k_u.misc.y;
    return k_rim(n, k_canvas_in(n, uv)) * k_u.box.x / max(wide, 1e-3);
}
fn k_moved(n: i32, c: vec2f) -> vec2f { return textureSampleLevel(k_flow, k_samp, clamp(c, vec2f(0.0), vec2f(1.0)), n, 0.0).xy; }
fn k_moved_here(n: i32, c: vec2f) -> vec2f { return k_local(c + k_moved(n, c)) - k_local(c); }
fn k_moved_in(i: i32, uv: vec2f) -> vec2f {
    let c = k_canvas_in(i, uv);
    let back = k_u.in_local[i];
    return k_through(back, c + k_moved(i + 1, c)) - k_through(back, c);
}
fn k_inside(c: vec2f) -> f32 { return select(0.0, 1.0, all(c >= vec2f(0.0)) && all(c <= vec2f(1.0))); }

fn k_curve_out(c: vec3f) -> vec3f {
    let a = abs(c);
    return sign(c) * select(1.055 * pow(a, vec3f(1.0 / 2.4)) - 0.055, a * 12.92, a <= vec3f(0.0031308));
}
fn k_curve_in(c: vec3f) -> vec3f {
    let a = abs(c);
    return sign(c) * select(pow((a + 0.055) / 1.055, vec3f(2.4)), a / 12.92, a <= vec3f(0.04045));
}
// A stored pixel (premultiplied) as a plain color, and back.
fn k_read(p: vec4f) -> vec4f {
    if (p.a <= 0.0001) { return vec4f(0.0); }
    var rgb = p.rgb / p.a;
    if (k_u.misc.z > 0.5) { rgb = k_curve_out(rgb); }
    return vec4f(rgb, p.a);
}
fn k_write(c: vec4f) -> vec4f {
    var rgb = c.rgb;
    // A stray NaN or infinity would spread through every later blur, so it becomes black here.
    if (!(dot(rgb, rgb) < 1e8)) { rgb = vec3f(0.0); }
    let a = select(0.0, clamp(c.a, 0.0, 1.0), c.a > 0.0);
    if (k_u.misc.z > 0.5) { rgb = k_curve_in(rgb); } else { rgb = clamp(rgb, vec3f(0.0), vec3f(1.0)); }
    return vec4f(rgb * a, a);
}
fn k_keep(v: vec4f) -> vec4f {
    if (!(dot(v, v) < 1e9)) { return vec4f(0.0); }
    return v;
}
// Picture `n` (0 this layer's, then each input's, 9 the leaving shot's, -1 another) is `t` on the
// canvas. A program that reads more than that has the three functions of roams.wgsl here.
fn k_there(n: i32, c: vec2f) -> f32 { return k_inside(c); }
fn k_held(n: i32, c: vec2f) -> vec2f { return clamp(c, vec2f(0.0), vec2f(1.0)); }
fn k_tap(n: i32, t: texture_2d<f32>, c: vec2f, lod: f32) -> vec4f { return textureSampleLevel(t, k_samp, c, lod); }
fn k_get(n: i32, t: texture_2d<f32>, c: vec2f) -> vec4f {
    k_seen = c;
    return k_read(k_tap(n, t, c, k_lod)) * k_there(n, c);
}
// A picture that goes on mirrored past its edges.
fn k_fold(uv: vec2f) -> vec2f { return 1.0 - abs(1.0 - (uv - 2.0 * floor(uv * 0.5))); }
fn k_get_held(n: i32, t: texture_2d<f32>, c: vec2f) -> vec4f { return k_get(n, t, k_held(n, c)); }
// The picture a dot or a surface shows: the layer, or in a transition one shot or a mix of both.
fn k_shown(shot: f32, c: vec2f) -> vec4f {
    if (!K_SHOTS || shot >= 1.0) { return k_get(0, k_layer, c); }
    if (shot <= 0.0) { return k_get(9, k_from, c); }
    k_seen = c;
    let a = k_tap(9, k_from, c, k_lod) * k_there(9, c);
    let b = k_tap(0, k_layer, c, k_lod) * k_there(0, c);
    return k_read(mix(a, b, shot));
}
// The average of a picture over the patch one pixel covers: `c` is its middle and `x` and `y` are
// how far it reaches across and down. The 16 places are spread along the longer side.
fn k_wide(n: i32, t: texture_2d<f32>, m: mat3x3f, uv: vec2f, x: vec2f, y: vec2f) -> vec4f {
    let turned = dot(y, y) > dot(x, x);
    let long = select(x, y, turned);
    let short = select(y, x, turned);
    var sum = vec4f(0.0);
    for (var i = 0; i < 16; i++) {
        let a = (f32(i) + 0.5) / 16.0 - 0.5;
        let b = fract(f32(i) * 0.61803399 + 0.5) - 0.5;
        let c = k_through(m, uv + long * a + short * b);
        sum += k_tap(n, t, c, 0.0) * k_there(n, c);
    }
    return k_read(sum / 16.0);
}
fn k_soft(n: i32, t: texture_2d<f32>, uv: vec2f, radius: f32) -> vec4f {
    let reach = radius * k_u.misc.y * k_u.res.zw;
    let c = k_canvas(uv);
    var sum = k_tap(n, t, c, 0.0);
    var total = 1.0;
    for (var i = 1; i < 24; i++) {
        let r = sqrt(f32(i) / 24.0);
        let a = f32(i) * 2.39996323;
        let w = 1.0 - r * 0.6;
        sum += k_tap(n, t, k_held(n, c + vec2f(cos(a), sin(a)) * r * reach), 0.0) * w;
        total += w;
    }
    return k_read(sum / total);
}

fn k_hash1(n: f32) -> f32 { return fract(sin(n * 127.1 + 311.7) * 43758.5453); }
fn k_hash(p: vec2f) -> f32 {
    var q = fract(vec3f(p.xyx) * 0.1031);
    q += dot(q, q.yzx + 33.33);
    return fract((q.x + q.y) * q.z);
}
fn k_hash2(p: vec2f) -> vec2f {
    var q = fract(vec3f(p.xyx) * vec3f(0.1031, 0.1030, 0.0973));
    q += dot(q, q.yzx + 33.33);
    return fract((q.xx + q.yz) * q.zy);
}
// Three numbers in 0..1 from three whole ones, each of 16 million values: the float hashes above
// repeat after some 16 thousand, which stacks the dots of a dense picture on top of each other.
fn k_random(key: vec3u) -> vec3f {
    var v = key * 1664525u + 1013904223u;
    v += v.yzx * v.zxy;
    v ^= v >> vec3u(16u);
    v += v.yzx * v.zxy;
    return vec3f(v >> vec3u(8u)) / 16777216.0;
}
fn k_hash3(p: vec2f) -> vec3f {
    var q = fract(vec3f(p.xyx) * vec3f(0.1031, 0.1030, 0.0973));
    q += dot(q, q.yxz + 33.33);
    return fract((q.xxy + q.yzz) * q.zyx);
}
fn k_hash33(p: vec3f) -> f32 {
    var q = fract(p * 0.1031);
    q += dot(q, q.zyx + 31.32);
    return fract((q.x + q.y) * q.z);
}
fn k_noise(p: vec2f) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    return mix(mix(k_hash(i), k_hash(i + vec2f(1.0, 0.0)), u.x),
               mix(k_hash(i + vec2f(0.0, 1.0)), k_hash(i + vec2f(1.0, 1.0)), u.x), u.y);
}
fn k_noise3(p: vec3f) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let e = vec2f(0.0, 1.0);
    return mix(
        mix(mix(k_hash33(i), k_hash33(i + e.yxx), u.x), mix(k_hash33(i + e.xyx), k_hash33(i + e.yyx), u.x), u.y),
        mix(mix(k_hash33(i + e.xxy), k_hash33(i + e.yxy), u.x), mix(k_hash33(i + e.xyy), k_hash33(i + e.yyy), u.x), u.y),
        u.z);
}
fn k_fbm(p0: vec2f) -> f32 {
    var p = p0;
    var v = 0.0;
    var a = 0.5;
    let m = mat2x2f(0.8, 0.6, -0.6, 0.8);
    for (var i = 0; i < 5; i++) {
        v += a * k_noise(p);
        p = m * p * 2.03 + vec2f(17.3, 9.1);
        a *= 0.5;
    }
    return v / 0.96875;
}
fn k_fbm3(p0: vec3f) -> f32 {
    var p = p0;
    var v = 0.0;
    var a = 0.5;
    for (var i = 0; i < 4; i++) {
        v += a * k_noise3(p);
        p = p.yzx * 2.03 + vec3f(17.3, 9.1, 4.7);
        a *= 0.5;
    }
    return v / 0.9375;
}
fn k_flat(uv: vec2f) -> vec3f { return vec3f((uv - 0.5) * size, 0.0); }
// A place where picture `n` is solid (0 this layer's, then each input's, 5 the leaving shot's), in
// the canvas. It walks down smaller and smaller copies of the picture's ink and goes to the part
// that holds share `id` of it, so numbers that are spread evenly land spread evenly over the ink.
fn k_place(t: texture_2d<f32>, n: i32, id: f32) -> vec2f {
    var cell = vec2i(0);
    var share = clamp(id, 0.0, 0.9999999);
    for (var level = i32(textureNumLevels(k_ink_map)) - 2; level >= 0; level--) {
        cell *= 2;
        let a = textureLoad(k_ink_map, cell, n, level).x;
        let b = textureLoad(k_ink_map, cell + vec2i(1, 0), n, level).x;
        let c = textureLoad(k_ink_map, cell + vec2i(0, 1), n, level).x;
        let d = textureLoad(k_ink_map, cell + vec2i(1, 1), n, level).x;
        // The upper or lower half first, then the left or right of it; what is left of the share goes on down.
        var want = share * (a + b + c + d);
        var side = vec2f(a, b);
        if (want >= a + b) { want -= a + b; side = vec2f(c, d); cell.y += 1; }
        var held = side.x;
        if (want >= side.x && side.y > 0.0) { want -= side.x; held = side.y; cell.x += 1; }
        share = clamp(want / max(held, 1e-9), 0.0, 0.9999999);
    }
    let grid = vec2f(textureDimensions(k_ink_map));
    var at = vec2f(0.5);
    for (var i = 0; i < 4; i++) {
        at = (vec2f(cell) + k_random(vec3u(bitcast<u32>(id), bitcast<u32>(seed), u32(i))).xy) / grid;
        if (textureSampleLevel(t, k_samp, at, 0.0).a > 0.5) { break; }
    }
    return at;
}
fn k_spot(id: f32) -> vec2f {
    k_ink0 = true;
    if (K_SHOTS) { k_ink9 = true; return k_local(k_place(k_from, 9, id)); }
    return k_local(k_place(k_layer, 0, id));
}
// One of `n` numbers for each of them, mixed up: no number comes twice.
fn k_shuffled(i: u32, n: u32) -> u32 {
    let bits = 32u - countLeadingZeros(max(n, 2u) - 1u);
    let top = (1u << bits) - 1u;
    let half = max(bits / 2u, 1u);
    var x = i;
    // Numbers past the end go around again until they land inside.
    for (var turn = 0; turn < 64; turn++) {
        x = (x ^ bitcast<u32>(seed)) & top;
        x = (x * 0x9E3779B1u) & top;
        x ^= x >> half;
        x = (x * 0x85EBCA6Bu + 0x3C6EF372u) & top;
        x ^= x >> half;
        x = (x * 0xC2B2AE35u) & top;
        x ^= x >> half;
        if (x < n) { break; }
    }
    return min(x, n - 1u);
}
fn k_turn(v: vec3f, a: vec3f) -> vec3f {
    var p = v;
    let s = sin(a);
    let c = cos(a);
    p = vec3f(p.x, c.x * p.y - s.x * p.z, s.x * p.y + c.x * p.z);
    p = vec3f(c.y * p.x + s.y * p.z, p.y, -s.y * p.x + c.y * p.z);
    return vec3f(c.z * p.x - s.z * p.y, s.z * p.x + c.z * p.y, p.z);
}
// Scene units from the layer's middle to clip space, with real perspective.
fn k_project(p: vec3f) -> vec4f {
    let lens = k_u.shape.z;
    let w = (lens - p.z) / lens;
    let c = k_u.to_canvas * vec3f(p.xy / size + 0.5 * w, w);
    return vec4f(2.0 * c.x - c.z, c.z - 2.0 * c.y, (c.z - 0.02) * 1.0008, c.z);
}
// How much light a surface that looks along `n` gets from the sun: 1 when it looks right at it.
fn k_key(n: vec3f) -> f32 { return 0.2 + 0.85 * clamp(dot(n, K_SUN) * 0.8 + 0.2, 0.0, 1.0); }
fn k_shade(color: vec3f, n: vec3f, rough: f32) -> vec3f {
    let r = clamp(rough, 0.0, 1.0);
    let shine = pow(clamp(dot(n, normalize(K_SUN + vec3f(0.0, 0.0, 1.0))), 0.0, 1.0), mix(140.0, 5.0, sqrt(r)));
    return color * k_key(n) + vec3f(shine * mix(0.7, 0.04, r));
}
// The frame `back` beats before the newest kept one that is not later than now (after it, below 0).
fn k_moment(s: i32, back: f32, c: vec2f) -> vec4f {
    let ring = k_u.times[s];
    return textureSampleLevel(k_past, k_samp, c, i32(ring.x + (ring.z - back + ring.y) % ring.y), 0.0);
}
// Picture s as it was `ago` seconds before; `now` is the same picture as it is.
fn k_past_of(s: i32, now: texture_2d<f32>, ago: f32, c: vec2f) -> vec4f {
    let count = max(k_u.field.z, 1.0);
    // the newest kept frame is a little old itself: in between, the picture as it is now fills in
    let since = max(ago, 0.0) - k_u.past.x;
    if (since < 0.0) {
        let part = k_between(clamp(1.0 + since / max(k_u.past.x, 1e-5), 0.0, 1.0));
        return k_read(mix(textureSampleLevel(now, k_samp, c, 0.0), k_moment(s, 0.0, c), part)) * k_inside(c);
    }
    let at = k_nearest(min(since / max(k_u.field.w, 1e-4), count - 1.0));
    let lo = floor(at);
    let hi = min(lo + 1.0, count - 1.0);
    return k_read(mix(k_moment(s, lo, c), k_moment(s, hi, c), at - lo)) * k_inside(c);
}
// Picture s as it will be `ahead` seconds from now.
fn k_next_of(s: i32, now: texture_2d<f32>, ahead: f32, c: vec2f) -> vec4f {
    let count = max(k_u.field.z, 1.0);
    let every = max(k_u.field.w, 1e-4);
    let first = max(every - k_u.past.x, 1e-5);
    let since = max(ahead, 0.0) - first;
    if (since < 0.0) {
        let part = k_between(clamp(1.0 + since / first, 0.0, 1.0));
        return k_read(mix(textureSampleLevel(now, k_samp, c, 0.0), k_moment(s, -1.0, c), part)) * k_inside(c);
    }
    let at = k_nearest(min(since / every, count - 1.0));
    let lo = floor(at);
    let hi = min(lo + 1.0, count - 1.0);
    return k_read(mix(k_moment(s, -1.0 - lo, c), k_moment(s, -1.0 - hi, c), at - lo)) * k_inside(c);
}
// `sharp` shows the nearer of two frames instead of a mix. A little over half, so a moment right
// between two of them does not flicker.
fn k_nearest(at: f32) -> f32 {
    if (K_SHARP) { return floor(at + 0.51); }
    return at;
}
fn k_between(part: f32) -> f32 {
    if (K_SHARP) { return floor(part + 0.51); }
    return part;
}

// A liquid's velocity along the canvas (scene units a second), and where it came from last step.
fn k_stream(c: vec2f) -> vec2f { return textureSampleLevel(k_was2, k_samp, c, 0.0).xy; }
fn k_scene() -> vec2f { return k_u.res.xy / k_u.misc.y; }
fn k_upstream(c: vec2f) -> vec2f {
    let step_by = k_u.past.z / k_scene();
    let half_way = c - k_stream(c) * step_by * 0.5;
    return c - k_stream(half_way) * step_by;
}
// The layer's own right and down on the canvas, one long.
fn k_edges() -> vec4f {
    let x = k_u.axes.xy * k_scene();
    let y = k_u.axes.zw * k_scene();
    return vec4f(x / max(length(x), 1e-6), y / max(length(y), 1e-6));
}

// How far away the picture is at `uv`. The map is coarser than the picture, so of the map's cells
// around it the ones that show the same color count; where near and far meet, the side with more
// of them wins, so an edge is a step and never a ramp.
fn k_far(uv: vec2f) -> f32 {
    let grid = vec2f(textureDimensions(k_depth));
    let here = k_tap(0, k_layer, k_canvas(uv), 0.0).rgb;
    let first = floor(uv * grid - 0.5);
    var seen: array<vec2f, 16>;
    var low = 1.0;
    var high = 0.0;
    var all = vec2f(0.0);
    for (var i = 0; i < 16; i++) {
        let p = (first + vec2f(f32(i % 4), f32(i / 4)) - 0.5) / grid;
        let off = (p - uv) * grid;
        let color = k_tap(0, k_layer, k_canvas(p), 0.0).rgb - here;
        let w = exp(-dot(off, off) * 0.4 - dot(color, color) * 40.0) + 1e-6;
        let d = textureSampleLevel(k_depth, k_samp, p, 0.0).x;
        seen[i] = vec2f(d * w, w);
        all += seen[i];
        low = min(low, d);
        high = max(high, d);
    }
    let gap = high - low;
    let plain = all.x / all.y;
    if (gap < 0.05) { return plain; }
    var near = vec2f(0.0);
    var far = vec2f(0.0);
    for (var i = 0; i < 16; i++) {
        let part = (seen[i].x / seen[i].y - low) / gap;
        near += seen[i] * step(part, 0.34);
        far += seen[i] * step(0.66, part);
    }
    let side = select(near, far, far.y > near.y);
    return mix(plain, side.x / max(side.y, 1e-9), smoothstep(0.05, 0.1, gap));
}
fn k_facing(uv: vec2f) -> vec3f {
    let e = 3.0 / vec2f(textureDimensions(k_depth));
    let here = k_far(uv);
    let left = here - k_far(uv - vec2f(e.x, 0.0));
    let right = k_far(uv + vec2f(e.x, 0.0)) - here;
    let up = here - k_far(uv - vec2f(0.0, e.y));
    let down = k_far(uv + vec2f(0.0, e.y)) - here;
    // The gentler side: the other one may be past the edge of the thing.
    var slope = vec2f(select(right, left, abs(left) < abs(right)), select(down, up, abs(up) < abs(down)));
    // The map's own steps are no slope: a flat sky would show them as stripes.
    slope = sign(slope) * max(abs(slope) - 0.0015, vec2f(0.0));
    return normalize(vec3f(slope / (e * vec2f(aspect, 1.0)) * K_RELIEF, 1.0));
}
const K_RELIEF: f32 = 2.5;
// Depth as a distance in heights of the layer: it grows faster and faster, so a sky is out of reach.
fn k_away(d: f32) -> f32 { return 1.0 / (1.35 - clamp(d, -0.5, 1.0)) - 0.74; }
// The picture as a space: `copy` 0 is the picture, torn where something near ends; `copy` 1 is what
// stands behind it, grown inward from around the near thing.
const K_TEAR: f32 = 0.09;
fn k_raw(uv: vec2f) -> f32 { return textureSampleLevel(k_depth, k_samp, uv, 0.0).x; }
// How much nearer something is within `cells` of the mesh around `uv`; `own` is the depth there.
fn k_nearby(uv: vec2f, own: f32, cells: f32) -> f32 {
    let step = max(vec2f(cells / max(k_u.shape.w, 1.0)), 1.5 / vec2f(textureDimensions(k_depth)));
    var low = own;
    for (var i = 0; i < 16; i++) {
        let a = f32(i) * 0.785398;
        low = min(low, k_raw(uv + vec2f(cos(a), sin(a)) * step * select(1.0, 0.5, i > 7)));
    }
    return select(own, low, k_away(own) - k_away(low) > K_TEAR);
}
// What is seen past the edge of the thing at `uv`: its color and depth, and how much of it was found.
fn k_past_edge(uv: vec2f, own: f32, color: bool) -> array<vec4f, 2> {
    var sum = vec4f(0.0);
    var far = vec2f(0.0);
    for (var r = 2; r <= 10; r++) {
        let long = 0.2 * f32(r * r) / 100.0;
        for (var i = 0; i < 16; i++) {
            let a = (f32(i) + 0.5 * f32(r % 2)) * 0.392699;
            let way = vec2f(cos(a) / aspect, sin(a));
            let p = uv + way * long;
            let d = k_raw(p);
            // A thing's own soft rim is no background: the picture must be far a little before `p` too.
            let clean = min(d, k_raw(p - way * min(long * 0.9, 0.022)));
            if (any(p != clamp(p, vec2f(0.0), vec2f(1.0))) || k_away(clean) - k_away(own) < K_TEAR * 1.5) { continue; }
            let w = 1.0 / (long * long * long);
            far += vec2f(d, 1.0) * w;
            if (color) { sum += k_get(0, k_layer, k_canvas(p)) * w; }
        }
    }
    return array<vec4f, 2>(sum / max(far.y, 1e-9), vec4f(far.x / max(far.y, 1e-9), far.y, 0.0, 0.0));
}
// Which place of the picture the mesh shows at `uv`: past a side that touches the canvas's edge the
// picture goes on (mirrored), so a camera move does not show where it ends.
fn k_reach(uv: vec2f) -> vec2f {
    let low = k_canvas(vec2f(0.0));
    let high = k_canvas(vec2f(1.0));
    return mix(-0.2 * step(low, vec2f(0.01)), 1.0 + 0.2 * step(vec2f(0.99), high), uv);
}
fn k_folded(q: vec2f) -> vec2f { return 1.0 - abs(1.0 - abs(q)); }
fn k_space(uv: vec2f, deep: f32) -> vec3f {
    let q = k_reach(uv);
    let at = k_folded(q);
    var d = k_far(at);
    var back = 0.0;
    if (copy < 0.5) {
        d = k_nearby(at, d, 1.6);
    } else {
        let past = k_past_edge(at, d, false)[1];
        d = select(d, past.x, past.y > 0.0);
        back = 0.002 * size.y;
    }
    let z = -(k_away(d) - k_away(0.0)) / (k_away(1.0) - k_away(0.0)) * deep * size.y - back;
    return vec3f(k_flat(q).xy * (k_u.shape.z - z) / k_u.shape.z, z);
}
fn k_space_color(uv: vec2f) -> vec4f {
    let at = k_folded(k_reach(uv));
    let own = k_far(at);
    let c = k_get(0, k_layer, k_canvas(at));
    if (copy < 0.5) { return c * step(own, k_nearby(at, own, 3.2)); }
    // Its rim is filled as well: the picture mixes the near thing's color in there.
    let past = k_past_edge(at, k_nearby(at, own, 4.0), true);
    return select(c, past[0], past[1].y > 0.0);
}
fn k_lamp(uv: vec2f, at: vec3f, reach: f32) -> f32 {
    let wide = vec2f(aspect, 1.0);
    let from_far = k_far(uv);
    let to = vec3f((at.xy - uv) * wide, k_away(from_far) - k_away(at.z));
    let away = length(to);
    let falls = clamp(1.0 - away / max(reach, 1e-4), 0.0, 1.0);
    if (falls <= 0.0) { return 0.0; }
    let light = clamp(dot(k_facing(uv), to / max(away, 1e-4)) * 0.85 + 0.15, 0.0, 1.0);
    // Something nearer to the viewer than the straight way to the lamp stands in its light.
    var open = 1.0;
    for (var i = 1; i <= 24; i++) {
        let part = f32(i) / 25.0;
        let p = mix(uv, at.xy, part);
        let ray = mix(from_far, at.z, part);
        let front = ray - textureSampleLevel(k_depth, k_samp, p, 0.0).x;
        let blocks = smoothstep(0.02, 0.06, front) * (1.0 - smoothstep(0.25, 0.4, front));
        open = min(open, 1.0 - blocks);
    }
    return light * falls * falls * open;
}

//# PI
const PI: f32 = 3.14159265;
//# TAU
const TAU: f32 = 6.28318531;
//# layer
fn layer(uv: vec2f) -> vec4f { return k_get(0, k_layer, k_canvas(uv)); }
//# layer_wide
fn layer_wide(uv: vec2f, x: vec2f, y: vec2f) -> vec4f { return k_wide(0, k_layer, k_u.to_canvas, uv, x, y); }
//# layer_mirror
fn layer_mirror(uv: vec2f) -> vec4f { return k_get_held(0, k_layer, k_canvas(k_fold(uv))); }
//# layer_wrap
fn layer_wrap(uv: vec2f) -> vec4f { return k_get(0, k_layer, k_canvas(fract(uv))); }
//# layer_hold
fn layer_hold(uv: vec2f) -> vec4f { return k_get_held(0, k_layer, k_canvas(clamp(uv, vec2f(0.0), vec2f(1.0)))); }
//# soft
fn soft(uv: vec2f, radius: f32) -> vec4f { return k_soft(0, k_layer, uv, radius); }
//# from_shot
fn from_shot(uv: vec2f) -> vec4f { return k_get(9, k_from, k_canvas(uv)); }
//# to_shot
fn to_shot(uv: vec2f) -> vec4f { return k_get(0, k_layer, k_canvas(uv)); }
//# from_shot_mirror
fn from_shot_mirror(uv: vec2f) -> vec4f { return k_get(9, k_from, k_canvas(k_fold(uv))); }
//# to_shot_mirror
fn to_shot_mirror(uv: vec2f) -> vec4f { return k_get(0, k_layer, k_canvas(k_fold(uv))); }
//# soft_from
fn soft_from(uv: vec2f, radius: f32) -> vec4f { return k_soft(9, k_from, uv, radius); }
//# soft_to
fn soft_to(uv: vec2f, radius: f32) -> vec4f { return k_soft(0, k_layer, uv, radius); }
//# behind
fn behind(uv: vec2f) -> vec4f { return k_get(-1, k_behind, clamp(k_canvas(uv), vec2f(0.0), vec2f(1.0))); }
//# soft_behind
fn soft_behind(uv: vec2f, radius: f32) -> vec4f { return k_soft(-1, k_behind, uv, radius); }
//# before
fn before(ago: f32, uv: vec2f) -> vec4f { k_back0 = true; return k_past_of(0, k_layer, ago, k_canvas(uv)); }
//# after
fn after(ahead: f32, uv: vec2f) -> vec4f { k_ahead0 = true; return k_next_of(0, k_layer, ahead, k_canvas(uv)); }
//# to_shot_before
fn to_shot_before(ago: f32, uv: vec2f) -> vec4f { k_back0 = true; return k_past_of(0, k_layer, ago, k_canvas(uv)); }
//# to_shot_after
fn to_shot_after(ahead: f32, uv: vec2f) -> vec4f { k_ahead0 = true; return k_next_of(0, k_layer, ahead, k_canvas(uv)); }
//# from_shot_before
fn from_shot_before(ago: f32, uv: vec2f) -> vec4f { k_back9 = true; return k_past_of(9, k_from, ago, k_canvas(uv)); }
//# from_shot_after
fn from_shot_after(ahead: f32, uv: vec2f) -> vec4f { k_ahead9 = true; return k_next_of(9, k_from, ahead, k_canvas(uv)); }
//# edge
fn edge(uv: vec2f) -> f32 { return textureSampleLevel(k_edge, k_samp, clamp(k_canvas(uv), vec2f(0.0), vec2f(1.0)), 0.0).x; }
//# depth
fn depth(uv: vec2f) -> f32 { return k_far(uv); }
//# facing
// Which way the surface there looks: x right, y down, z toward the viewer.
fn facing(uv: vec2f) -> vec3f { return k_facing(uv); }
//# space_at
// The point's place when the picture is a space `deep` layer heights long: seen from the front it
// looks as it did, and `turn` or a push toward the viewer moves the camera through it.
fn space_at(uv: vec2f, deep: f32) -> vec3f { return k_space(uv, deep); }
//# space_color
// Its color: with `//! copies 2` the second copy shows what was behind each near thing.
fn space_color(uv: vec2f) -> vec4f { return k_space_color(uv); }
//# space_uv
// Which place of the picture shows there: read `lamp`, `depth` or `facing` with it.
fn space_uv(uv: vec2f) -> vec2f { return k_folded(k_reach(uv)); }
//# lamp
// How much light a lamp inside the shot throws on what is at `uv`: `at.xy` is its place in uv and
// `at.z` its depth (0 near, 1 far, below 0 in front of everything), `reach` in heights of the layer.
fn lamp(uv: vec2f, at: vec3f, reach: f32) -> f32 { return k_lamp(uv, at, reach); }
//# flow
fn flow(uv: vec2f) -> vec2f { k_moves0 = true; return k_moved_here(0, k_canvas(uv)); }
//# was
fn was(uv: vec2f) -> vec4f { return textureSampleLevel(k_was, k_samp, k_canvas(uv), 0.0); }
//# was2
fn was2(uv: vec2f) -> vec4f { return textureSampleLevel(k_was2, k_samp, k_canvas(uv), 0.0); }
//# state
fn state(uv: vec2f) -> vec4f { return textureSampleLevel(k_now, k_samp, k_canvas(uv), 0.0); }
//# state2
fn state2(uv: vec2f) -> vec4f { return textureSampleLevel(k_was2, k_samp, k_canvas(uv), 0.0); }
//# stream
fn stream(uv: vec2f) -> vec2f { let v = k_stream(k_canvas(uv)); let e = k_edges(); return vec2f(dot(v, e.xy), dot(v, e.zw)); }
//# carried
fn carried(uv: vec2f) -> vec4f { return textureSampleLevel(k_was, k_samp, k_upstream(k_canvas(uv)), 0.0); }
//# origin
fn origin(uv: vec2f) -> vec2f { return uv - state(uv).xy; }
//# wall
fn wall(uv: vec2f) -> f32 { return 0.0; }
//# band
fn band(i: i32) -> f32 { k_band = true; let n = clamp(i, 0, 7); return k_u.bands[n / 4][n % 4]; }
//# spot
fn spot(id: f32) -> vec2f { return k_spot(id); }
//# uv_of
fn uv_of(pos: vec3f) -> vec2f { return pos.xy / size + 0.5; }
//# on_canvas
// A place of this layer in scene pixels, as layers are placed: (0, 0) is the canvas's corner.
fn on_canvas(uv: vec2f) -> vec2f { return k_canvas(uv) * k_scene(); }
//# from_canvas
fn from_canvas(p: vec2f) -> vec2f { return k_local(p / k_scene()); }
//# flat_at
fn flat_at(uv: vec2f) -> vec3f { return k_flat(uv); }
//# turn
fn turn(v: vec3f, angles: vec3f) -> vec3f { return k_turn(v, angles); }
//# rot
fn rot(a: f32) -> mat2x2f { let s = sin(a); let c = cos(a); return mat2x2f(c, s, -s, c); }
//# hash1
fn hash1(n: f32) -> f32 { return k_hash1(n); }
//# hash
fn hash(p: vec2f) -> f32 { return k_hash(p); }
//# hash2
fn hash2(p: vec2f) -> vec2f { return k_hash2(p); }
//# hash3
fn hash3(p: vec2f) -> vec3f { return k_hash3(p); }
//# hash31
fn hash31(p: vec3f) -> f32 { return k_hash33(p); }
//# hash33
fn hash33(p: vec3f) -> vec3f {
    var q = fract(p * vec3f(0.1031, 0.1030, 0.0973));
    q += dot(q, q.yxz + 33.33);
    return fract((q.xxy + q.yxx) * q.zyx);
}
//# noise
fn noise(p: vec2f) -> f32 { return k_noise(p); }
//# noise3
fn noise3(p: vec3f) -> f32 { return k_noise3(p); }
//# fbm
fn fbm(p: vec2f) -> f32 { return k_fbm(p); }
//# fbm3
fn fbm3(p: vec3f) -> f32 { return k_fbm3(p); }
//# curl
fn curl(p: vec2f) -> vec2f {
    let e = 0.05;
    return vec2f(k_fbm(p + vec2f(0.0, e)) - k_fbm(p - vec2f(0.0, e)), k_fbm(p - vec2f(e, 0.0)) - k_fbm(p + vec2f(e, 0.0))) / (2.0 * e);
}
//# cells
fn cells(p: vec2f) -> vec3f {
    // distance to the nearest point, to the second nearest, and the nearest one's random number
    let i = floor(p);
    let f = fract(p);
    var best = vec3f(8.0, 8.0, 0.0);
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let g = vec2f(f32(x), f32(y));
            let d = length(g + k_hash2(i + g) - f);
            if (d < best.x) { best = vec3f(d, best.x, k_hash(i + g + 91.7)); } else if (d < best.y) { best.y = d; }
        }
    }
    return best;
}
//# palette
fn palette(t: f32, a: vec3f, b: vec3f, c: vec3f, d: vec3f) -> vec3f { return a + b * cos(6.28318531 * (c * t + d)); }
//# hsv
fn hsv(h: f32, s: f32, v: f32) -> vec3f {
    let k = abs(fract(vec3f(h) + vec3f(1.0, 2.0 / 3.0, 1.0 / 3.0)) * 6.0 - 3.0) - 1.0;
    return v * mix(vec3f(1.0), clamp(k, vec3f(0.0), vec3f(1.0)), s);
}
//# oklch
fn oklch(l: f32, c: f32, h: f32) -> vec3f {
    let a = c * cos(h);
    let b = c * sin(h);
    let q = vec3f(l + 0.3963377774 * a + 0.2158037573 * b, l - 0.1055613458 * a - 0.0638541728 * b, l - 0.0894841775 * a - 1.291485548 * b);
    let m = q * q * q;
    return k_curve_out(vec3f(4.0767416621 * m.x - 3.3077115913 * m.y + 0.2309699292 * m.z,
        -1.2684380046 * m.x + 2.6097574011 * m.y - 0.3413193965 * m.z,
        -0.0041960863 * m.x - 0.7034186147 * m.y + 1.707614701 * m.z));
}
//# lum
fn lum(c: vec3f) -> f32 { return dot(c, vec3f(0.2126, 0.7152, 0.0722)); }
//# over
fn over(top: vec4f, bottom: vec4f) -> vec4f {
    let a = top.a + bottom.a * (1.0 - top.a);
    if (a <= 0.0001) { return vec4f(0.0); }
    return vec4f((top.rgb * top.a + bottom.rgb * bottom.a * (1.0 - top.a)) / a, a);
}
//# remap
fn remap(v: f32, a: f32, b: f32, c: f32, d: f32) -> f32 { return c + (d - c) * clamp((v - a) / (b - a), 0.0, 1.0); }
//# ease_in
fn ease_in(t: f32) -> f32 { let x = clamp(t, 0.0, 1.0); return x * x * x; }
//# ease_out
fn ease_out(t: f32) -> f32 { let x = 1.0 - clamp(t, 0.0, 1.0); return 1.0 - x * x * x; }
//# ease_both
fn ease_both(t: f32) -> f32 { let x = clamp(t, 0.0, 1.0); return x * x * x * (x * (x * 6.0 - 15.0) + 10.0); }
//# spring
fn spring(t: f32) -> f32 { let x = max(t, 0.0); return 1.0 - exp(-6.0 * x) * cos(12.0 * x); }
//# circle
fn circle(p: vec2f, r: f32) -> f32 { return length(p) - r; }
//# rect
fn rect(p: vec2f, reach: vec2f, r: f32) -> f32 { let q = abs(p) - reach + r; return length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0) - r; }
//# line
fn line(p: vec2f, a: vec2f, b: vec2f) -> f32 { let q = b - a; return length(p - a - q * clamp(dot(p - a, q) / max(dot(q, q), 1e-6), 0.0, 1.0)); }
//# smin
fn smin(a: f32, b: f32, k: f32) -> f32 { let h = max(k - abs(a - b), 0.0) / max(k, 1e-6); return min(a, b) - h * h * k * 0.25; }
//# lit
fn lit(color: vec3f, n: vec3f, from_dir: vec3f) -> vec3f {
    // soft studio light: a wrapped key, a cool rim and a tight highlight
    let l = normalize(from_dir);
    let key = clamp(dot(n, l) * 0.6 + 0.4, 0.0, 1.0);
    let shine = pow(clamp(dot(n, normalize(l + vec3f(0.0, 0.0, 1.0))), 0.0, 1.0), 48.0);
    let rim = pow(1.0 - clamp(abs(n.z), 0.0, 1.0), 3.0);
    return color * (0.25 + 0.85 * key) + vec3f(shine * 0.45 + rim * 0.12);
}
//# shade
// `color` in the light of `//! sun`: `n` is the way the surface looks, `rough` 0 gloss to 1 chalk.
fn shade(color: vec3f, n: vec3f, rough: f32) -> vec3f { return k_shade(color, n, rough); }
