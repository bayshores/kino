//@ full
@vertex
fn vs_full(@builtin(vertex_index) v: u32) -> @builtin(position) vec4f {
    return vec4f(f32((v << 1u) & 2u) * 2.0 - 1.0, 1.0 - f32(v & 2u) * 2.0, 0.0, 1.0);
}
//@ look
// A side that leans away from the eye shows steps in its hard edges, and far off one pixel holds
// much of its picture, which flickers. There `paint` is read at several places inside the pixel.
// Four neighbors take the same number, which keeps slopes (`fwidth`) right.
fn k_packed(at: vec2f) -> i32 {
    let m = k_u.to_local;
    if (abs(m[0].z) + abs(m[1].z) < 1e-5) { return 1; }
    let c = (floor(at * 0.5) * 2.0 + 1.0) * k_u.res.zw;
    let depth = (m * vec3f(c, 1.0)).z;
    if (depth <= 1e-6) { return 1; }
    let uv = k_local(c);
    let x = (m[0].xy - uv * m[0].z) * k_u.res.z / depth * k_u.box.xy;
    let y = (m[1].xy - uv * m[1].z) * k_u.res.w / depth * k_u.box.xy;
    let units = max(length(x), length(y)) * k_u.misc.y;
    return i32(clamp(ceil(units / 1.5), 4.0, 8.0));
}
// The place of look i of n inside the pixel, spread along both of its sides (the middle, when it is
// the only one). A pixel on the border does not read past it, where a pattern goes on.
fn k_spread_in(c: vec2f, i: i32, n: i32) -> vec2f {
    let one = vec2f((f32(i) + 0.5) / f32(n), fract(f32(i) * 0.618034 + 0.5)) - 0.5;
    let uv = k_local(c + one * k_u.res.zw);
    let most = 0.5 + k_u.reach.xy - 1e-5;
    return select(clamp(uv, 0.5 - most, 0.5 + most), uv, K_SPILL);
}
//@ paint
@fragment
fn fs_paint(@builtin(position) at: vec4f) -> @location(0) vec4f {
    let c_at = at.xy * k_u.res.zw;
    let looks = k_packed(at.xy);
    var sum = vec4f(0.0);
    var done = 0;
    // Never more than the loops of a pixel may cost together.
    while (done == 0 || (done < looks && k_spent / u32(done) * u32(done + 1) < K_MOST_WORK)) {
        k_begin();
        k_fresh();
        let uv = k_spread_in(c_at, done, looks);
        sum += k_write(paint(uv));
        done += 1;
    }
    if (K_SHOW_CUT && k_spent > K_MOST_WORK) { return vec4f(1.0, 0.0, 1.0, 1.0); }
    return sum / f32(done) * k_cover(k_local(c_at), c_at);
}
//@ open
@fragment
fn fs_paint(@builtin(position) at: vec4f) -> @location(0) vec4f {
    let c_at = at.xy * k_u.res.zw;
    let open = k_u.box.z;
    let looks = select(1, K_LOOKS, open > 0.0);
    let leans = k_packed(at.xy) > 1;
    var sum = vec4f(0.0);
    var done = 0.0;
    for (var i = 0; i < looks; i++) {
        k_slip = ((f32(i) + 0.5) / f32(looks) - 0.5) * open;
        k_begin();
        k_fresh();
        let uv = k_spread_in(c_at, select(0, i, leans), select(1, looks, leans));
        sum += k_write(paint(uv));
        done += 1.0;
    }
    if (K_SHOW_CUT && k_spent > K_MOST_WORK) { return vec4f(1.0, 0.0, 1.0, 1.0); }
    return sum / done * k_cover(k_local(c_at), c_at);
}
//@ step
@fragment
fn fs_step(@builtin(position) at: vec4f) -> @location(0) vec4f {
    k_begin();
    return k_keep(step_state(k_local(at.xy * k_u.field.xy)));
}
//@ step2
@fragment
fn fs_step2(@builtin(position) at: vec4f) -> @location(0) vec4f {
    k_begin();
    return k_keep(step_state2(k_local(at.xy * k_u.field.xy)));
}
//@ force
@fragment
fn fs_step_force(@builtin(position) at: vec4f) -> @location(0) vec4f {
    k_begin();
    let c = at.xy * k_u.field.xy;
    let uv = k_local(c);
    let dt = k_u.past.z;
    let edges = k_edges();
    var v = k_stream(k_upstream(c)) * exp(-k_u.past.w * dt);
    let push = force(uv);
    v += (edges.xy * push.x + edges.zw * push.y) * dt;
    if (!(dot(v, v) < 1e9)) { v = vec2f(0.0); }
    return vec4f(v, 0.0, clamp(wall(uv), 0.0, 1.0));
}
//@ tiles
struct KDotOut {
    @builtin(position) at: vec4f,
    @location(0) q: vec2f,
    @location(1) @interpolate(flat) color: vec4f,
    @location(2) @interpolate(flat) home: vec3f,
    @location(3) @interpolate(flat) look: vec4f,
    // how far the program moved its color from the picture's
    @location(4) @interpolate(flat) tint: vec4f,
    @location(7) place: vec3f, //+staged
    // its middle; the radius of a ball, 0 for a flat dot, below 0 for one that is not drawn
    @location(8) @interpolate(flat) mid: vec4f, //+staged
    @location(9) @interpolate(flat) facing: vec3f, //+staged
}
// The dots cover the box and the letters that stick out of it.
fn k_grown() -> vec2f { return 1.0 + 2.0 * k_u.reach.xy; }
// What a dot is for as long as it lives.
fn k_who(i: u32) -> Dot {
    var d = k_new_dot(i);
    d.wide = size / k_u.shape.xy * k_grown();
    return d;
}
// A dot of the layer at rest.
fn k_rest(i: u32) -> Dot {
    let columns = u32(k_u.shape.x);
    let grid = k_u.shape.xy;
    var d = k_who(i);
    d.home = (vec2f(f32(i % columns), f32(i / columns)) + 0.5) / grid;
    d.home += (d.home - 0.5) * 2.0 * k_u.reach.xy;
    if (K_INK) { d.home = k_spot(d.id); }
    d.color = k_shown(d.shot, k_canvas(d.home));
    d.pos = k_flat(d.home);
    d.size = d.wide.x;
    d.stretch = vec2f(1.0, d.wide.y / d.size);
    d.round = select(0.0, 1.0, K_INK);
    d.image = select(1.0, 0.0, K_INK);
    return d;
}
// A round dot thinner than a pixel is drawn a pixel wide and that much fainter, or it is missed. Too
// faint for the canvas to add up, only some of them are drawn, so a small copy of the picture (a
// thumbnail, a preview) is as bright as the full one.
fn k_no_thinner(d0: Dot, i: u32) -> Dot {
    var d = d0;
    let wide = max(abs(d.stretch) * k_u.misc.y / max(k_project(d.pos).w, 0.02), vec2f(1e-4));
    let drawn = max(wide, vec2f(1.0));
    if (all(wide >= vec2f(1.0))) { return d; }
    let share = mix(1.0, wide.x * wide.y / (drawn.x * drawn.y), k_rounding(d.round));
    d.stretch *= mix(vec2f(1.0), drawn / wide, k_rounding(d.round));
    let faint = share * d.fade * 24.0;
    d.fade = select(share * d.fade, step(k_hash(vec2f(f32(i), copy + 0.5)), faint) / 24.0, faint < 1.0);
    return d;
}
@vertex
fn vs_dots(@builtin(vertex_index) v: u32, @builtin(instance_index) n: u32) -> KDotOut {
    return k_dot_vertex(v, n);
}
fn k_dot_vertex(v: u32, n: u32) -> KDotOut {
    k_begin();
    var corners = array<vec2f, 6>(vec2f(-0.5, -0.5), vec2f(0.5, -0.5), vec2f(-0.5, 0.5),
                                  vec2f(-0.5, 0.5), vec2f(0.5, -0.5), vec2f(0.5, 0.5));
    let q = corners[v];
    let i = n % u32(k_u.shape.w);
    copy = f32(n / u32(k_u.shape.w));
    let start = k_start(i);
    var d = scatter(start);
    // A dot larger than the canvas shows nothing more and costs the GPU its whole area.
    let widest = 2.0 * max(k_u.res.x, k_u.res.y) / k_u.misc.y;
    d.stretch = clamp(d.size * d.stretch, vec2f(-widest), vec2f(widest));
    d.size = 1.0;
    if (d.round > 0.0) { d = k_no_thinner(d, i); }
    let ball = d.round >= 0.5 && d.round <= 1.5; //+ball
    if (ball) { d.stretch = vec2f(min(abs(d.stretch.x), abs(d.stretch.y))); d.turn = vec3f(0.0); } //+ball
    var out: KDotOut;
    out.q = q;
    out.color = vec4f(d.color.rgb, d.color.a * clamp(d.fade, 0.0, 1.0));
    out.tint = d.color - start.color;
    out.home = vec3f(d.home, d.shot);
    out.look = vec4f(d.round, d.image, clamp(d.fade, 0.0, 1.0), 2.0 / max(abs(d.stretch.x) * k_u.misc.y, 0.5));
    let corner = k_turn(vec3f(q * d.size * d.stretch, 0.0), d.turn);
    out.at = k_project(d.pos + corner);
    let hidden = d.fade <= 0.002 || d.size <= 0.0 || (d.image < 0.5 && d.color.a <= 0.004);
    out.place = d.pos + corner; //+staged
    out.mid = vec4f(d.pos, 0.0); //+staged
    if (ball) { out.mid.w = 0.5 * d.stretch.x; } //+ball
    out.facing = k_turn(vec3f(0.0, 0.0, 1.0), d.turn); //+staged
    if (hidden) { out.mid.w = -1.0; } //+staged
    if (hidden || out.at.w <= 0.02) { out.at = vec4f(2.0, 2.0, 2.0, 1.0); }
    return out;
}
fn k_dot_color(in: KDotOut) -> vec4f {
    var c = in.color;
    if (in.look.y > 0.5) {
        c = k_shown(in.home.z, k_canvas(in.home.xy + in.q / k_u.shape.xy * k_grown())) + in.tint;
        c = vec4f(max(c.rgb, vec3f(0.0)), clamp(c.a, 0.0, 1.0) * in.look.z);
    }
    c.a *= k_dot_shape(in.q, in.look.x, in.look.w);
    return c;
}
//@ letters
struct KUnit {
    // its ink in the layer's own units: middle (from the layer's middle), width, height
    ink: vec4f,
    // the part that is drawn, in shares of the ink box from its middle: corner, size
    cell: vec4f,
    // that part in the atlas (0..1): corner, size
    spot: vec4f,
    shadow_cell: vec4f,
    shadow_spot: vec4f,
    // its average color
    shade: vec4f,
    // word, line, 1 when its color comes from the layer's picture, 0 when nothing of it is drawn
    who: vec4f,
}
@group(1) @binding(0) var<storage, read> k_units: array<KUnit>;
// far to near: letter + copies * letters, and the top bit for its shadow
@group(1) @binding(1) var<storage, read> k_order: array<u32>;
@group(1) @binding(2) var k_atlas: texture_2d<f32>;
struct KDotOut {
    @builtin(position) at: vec4f,
    @location(0) q: vec2f,
    @location(1) @interpolate(flat) color: vec4f,
    @location(2) home: vec2f,
    @location(3) @interpolate(flat) look: vec4f,
    @location(4) uv: vec2f,
    @location(5) @interpolate(flat) spot: vec4f,
    // 1 for its shadow, 1 when its color comes from the layer's picture, how much of it shows
    @location(6) @interpolate(flat) kind: vec3f,
    @location(7) place: vec3f, //+staged
    @location(8) @interpolate(flat) mid: vec4f, //+staged
    @location(9) @interpolate(flat) facing: vec3f, //+staged
    @location(10) @interpolate(flat) tint: vec4f,
}
// What a letter is for as long as it lives.
fn k_who(i: u32) -> Dot {
    let u = k_units[i];
    var d = k_new_dot(i);
    d.wide = u.ink.zw;
    d.word = u.who.x;
    d.line = u.who.y;
    return d;
}
// A letter where the text has it.
fn k_rest(i: u32) -> Dot {
    let u = k_units[i];
    var d = k_who(i);
    d.home = u.ink.xy / size + 0.5;
    d.color = u.shade;
    d.pos = vec3f(u.ink.xy, 0.0);
    d.size = u.ink.z;
    d.stretch = vec2f(1.0, u.ink.w / u.ink.z);
    return d;
}
var<private> k_tint: vec4f;
fn k_letter(n: u32) -> Dot {
    let total = u32(k_u.shape.w);
    copy = f32(n / total);
    let start = k_start(n % total);
    var d = scatter(start);
    k_tint = d.color - start.color;
    // As for tiles: nothing larger than the canvas shows more.
    let widest = 2.0 * max(k_u.res.x, k_u.res.y) / k_u.misc.y;
    d.size = clamp(d.size, -widest, widest);
    return d;
}
fn k_letter_at(d: Dot, q: vec2f) -> vec4f {
    return k_project(d.pos + k_turn(vec3f(q * d.size * d.stretch, 0.0), d.turn));
}
// Where each letter ends up: its distance, the pixels one unit of its text covers, whether any
// of it is on screen. The renderer sorts and picks each letter's sharpness from it.
@fragment
fn fs_place(@builtin(position) at: vec4f) -> @location(0) vec4f {
    k_begin();
    let n = u32(at.y) * 256u + u32(at.x);
    let total = u32(k_u.shape.w);
    if (n >= total * u32(copies)) { return vec4f(0.0); }
    let d = k_letter(n);
    let u = k_units[n % total];
    if (!(d.fade > 0.002) || d.size == 0.0 || u.who.w < 0.5) { return vec4f(0.0); }
    var nearest = 1e9;
    var low = vec2f(1e9);
    var high = vec2f(-1e9);
    var crosses = false;
    for (var i = 0u; i < 4u; i++) {
        let c = vec2f(f32(i & 1u), f32(i >> 1u));
        for (var s = 0; s < 2; s++) {
            let cell = select(u.shadow_cell, u.cell, s == 0);
            let p = k_letter_at(d, cell.xy + cell.zw * c);
            if (p.w <= 0.02) { crosses = true; } else {
                low = min(low, p.xy / p.w);
                high = max(high, p.xy / p.w);
            }
            if (s == 0) { nearest = min(nearest, p.w); }
        }
    }
    let seen = low.x < K_SEEN && low.y < K_SEEN && high.x > -K_SEEN && high.y > -K_SEEN;
    let unit = max(length(k_u.axes.xy * k_u.res.xy) / size.x, length(k_u.axes.zw * k_u.res.xy) / size.y);
    let grown = abs(d.size * d.stretch) / u.ink.zw;
    return vec4f(k_letter_at(d, vec2f(0.0)).w, unit * max(grown.x, grown.y) / max(nearest, 0.05),
                 select(0.0, 1.0, seen || crosses), 1.0);
}
@vertex
fn vs_dots(@builtin(vertex_index) v: u32, @builtin(instance_index) n: u32) -> KDotOut {
    return k_dot_vertex(v, n);
}
fn k_dot_vertex(v: u32, n: u32) -> KDotOut {
    k_begin();
    let slot = k_order[n];
    let shadow = (slot >> 31u) == 1u;
    let i = slot & 0x7fffffffu;
    let u = k_units[i % u32(k_u.shape.w)];
    let d = k_letter(i);
    var corners = array<vec2f, 6>(vec2f(0.0, 0.0), vec2f(1.0, 0.0), vec2f(0.0, 1.0),
                                  vec2f(0.0, 1.0), vec2f(1.0, 0.0), vec2f(1.0, 1.0));
    let c = corners[v];
    let cell = select(u.cell, u.shadow_cell, shadow);
    let spot = select(u.spot, u.shadow_spot, shadow);
    var out: KDotOut;
    out.q = cell.xy + cell.zw * c;
    out.at = k_letter_at(d, out.q);
    // A shadow lies a hair behind its letter, so no letter beside it is darkened.
    if (shadow) { out.at.z += out.at.w * 2e-5; }
    // Letters at one depth cover each other in reading order, as flat text does.
    let above = arrayLength(&k_order) - 1u - n;
    out.at.z += out.at.w * f32(above) * min(2.4e-7, 2e-4 / f32(arrayLength(&k_order)));
    out.color = d.color;
    out.tint = k_tint;
    out.home = (u.ink.xy + out.q * u.ink.zw) / size + 0.5;
    out.look = vec4f(d.round, d.image, 0.0, 2.0 / max(abs(d.size) * k_u.misc.y, 0.5));
    out.uv = spot.xy + spot.zw * c;
    out.spot = spot;
    out.kind = vec3f(select(0.0, 1.0, shadow), u.who.z, clamp(d.fade, 0.0, 1.0));
    out.place = d.pos + k_turn(vec3f(out.q * d.size * d.stretch, 0.0), d.turn); //+staged
    // The text's own soft shadow is a picture, not a thing the light meets.
    out.mid = vec4f(d.pos, select(0.0, -1.0, shadow)); //+staged
    out.facing = k_turn(vec3f(0.0, 0.0, 1.0), d.turn); //+staged
    return out;
}
// The letter's own ink. A tilted letter is read several times along its long side, so it stays
// sharp across; every read stays inside its own part of the atlas.
fn k_ink(uv: vec2f, spot: vec4f) -> vec4f {
    let grid = vec2f(textureDimensions(k_atlas));
    let across = dpdx(uv) * grid;
    let down = dpdy(uv) * grid;
    let a = length(across);
    let b = length(down);
    let taps = clamp(ceil(max(a, b) / max(min(a, b), 1.0) - 0.05), 1.0, 8.0);
    let along = select(down, across, a > b) / grid;
    let lod = clamp(log2(max(max(a, b) / taps, 1.0)) - 0.02, 0.0, 3.0);
    let low = spot.xy + 0.5 / grid;
    let high = spot.xy + spot.zw - 0.5 / grid;
    var sum = vec4f(0.0);
    for (var i = 0.0; i < taps; i += 1.0) {
        let at = uv + along * ((i + 0.5) / taps - 0.5);
        sum += textureSampleLevel(k_atlas, k_samp, clamp(at, low, high), lod);
    }
    sum /= taps;
    if (sum.a <= 0.0001) { return vec4f(0.0); }
    return vec4f(sum.rgb / sum.a, sum.a);
}
fn k_dot_color(in: KDotOut) -> vec4f {
    var c = k_ink(in.uv, in.spot);
    if (in.kind.x < 0.5) {
        if (in.kind.y > 0.5) {
            let seen = k_get(0, k_layer, k_canvas(in.home));
            c = vec4f(seen.rgb, min(c.a, seen.a));
        }
        let own = clamp(in.look.y, 0.0, 1.0);
        let worn = max(c.rgb + in.tint.rgb, vec3f(0.0));
        c = vec4f(mix(in.color.rgb, worn, own), c.a * clamp(mix(in.color.a, 1.0 + in.tint.a, own), 0.0, 1.0));
    }
    c.a *= in.kind.z * k_dot_shape(in.q, in.look.x, in.look.w);
    return c;
}
//@ dots
fn k_new_dot(i: u32) -> Dot {
    let key = vec3u(i, bitcast<u32>(seed), 0u);
    var d: Dot;
    d.index = f32(i);
    d.total = k_u.shape.w;
    d.id = k_random(key).x;
    if (K_TILES) { d.id = (f32(k_shuffled(i, u32(k_u.shape.w))) + 0.5) / k_u.shape.w; }
    d.pick = k_random(key + vec3u(0u, 0u, 1u));
    d.image = 1.0;
    d.fade = 1.0;
    return d;
}
// A tile that turns round loses its corners little by little, so a picture does not jump as it breaks up.
fn k_rounding(round: f32) -> f32 { return clamp(round * 5.0, 0.0, 1.0); }
// How much of a dot covers `q` (-0.5..0.5 across it): square, round or a glow.
fn k_dot_shape(q: vec2f, round: f32, soft_by: f32) -> f32 {
    let r = length(q) * 2.0;
    if (round > 1.5) { return exp(-4.5 * r * r) * smoothstep(1.0, 0.8, r); }
    if (round <= 0.0) { return 1.0; }
    let edge_at = mix(1.4143, 1.0, clamp(round, 0.0, 1.0));
    return 1.0 - smoothstep(edge_at - clamp(soft_by, 0.02, 0.5), edge_at, r) * k_rounding(round);
}
@fragment
fn fs_dots_solid(in: KDotOut) -> @location(0) vec4f {
    k_begin();
    let c = k_dot_color(in);
    if (c.a < 0.98) { discard; }
    return k_write(c);
}
@fragment
fn fs_dots_clear(in: KDotOut) -> @location(0) vec4f {
    k_begin();
    let c = k_dot_color(in);
    if (c.a <= 0.004 || (!K_ADD && c.a >= 0.98)) { discard; }
    var out = k_write(c);
    if (K_ADD) { out.a = min(max(out.r, max(out.g, out.b)), 1.0); }
    return out;
}
//@ mesh
// The smaller copy of the picture that fits steps this long, in shares of the canvas, per pixel.
fn k_blur_of(x: vec2f, y: vec2f) -> f32 {
    let reach = max(length(x * k_u.res.xy), length(y * k_u.res.xy));
    return clamp(log2(max(reach, 1.0)) - 0.35, 0.0, 6.0);
}
struct KMeshOut {
    @builtin(position) at: vec4f,
    @location(0) uv: vec2f,
    @location(1) place: vec3f,
    @location(2) normal: vec3f,
    @location(3) @interpolate(flat) copy: f32,
}
@vertex
fn vs_mesh(@builtin(vertex_index) v: u32, @builtin(instance_index) n: u32) -> KMeshOut {
    return k_mesh_vertex(v, n);
}
fn k_mesh_vertex(v: u32, n: u32) -> KMeshOut {
    k_begin();
    copy = f32(n);
    let side = u32(k_u.shape.w);
    let square = v / 6u;
    var corners = array<vec2f, 6>(vec2f(0.0, 0.0), vec2f(1.0, 0.0), vec2f(0.0, 1.0),
                                  vec2f(0.0, 1.0), vec2f(1.0, 0.0), vec2f(1.0, 1.0));
    let uv = (vec2f(f32(square % side), f32(square / side)) + corners[v % 6u]) / f32(side);
    let p = bend(uv);
    let e = 0.5 / f32(side);
    let across = bend(uv + vec2f(e, 0.0)) - bend(uv - vec2f(e, 0.0));
    let down = bend(uv + vec2f(0.0, e)) - bend(uv - vec2f(0.0, e));
    var out: KMeshOut;
    out.uv = uv;
    out.place = p;
    let n_raw = cross(across, down);
    out.normal = select(vec3f(0.0, 0.0, 1.0), n_raw / max(length(n_raw), 1e-9), length(n_raw) > 1e-9);
    out.copy = copy;
    out.at = k_project(p);
    return out;
}
fn k_mesh_color(in: KMeshOut) -> vec4f {
    copy = in.copy;
    place = in.place;
    normal = normalize(in.normal);
    front = dot(normal, vec3f(0.0, 0.0, k_u.shape.z) - place) > 0.0;
    if (!front) { normal = -normal; }
    let c_at = k_canvas(in.uv);
    k_lod = k_blur_of(dpdx(c_at), dpdy(c_at));
    return k_surface(in.uv);
}
@fragment
fn fs_mesh_solid(in: KMeshOut) -> @location(0) vec4f {
    k_begin();
    let c = k_mesh_color(in);
    if (c.a < 0.98) { discard; }
    return k_write(c);
}
@fragment
fn fs_mesh_clear(in: KMeshOut) -> @location(0) vec4f {
    k_begin();
    let c = k_mesh_color(in);
    if (c.a <= 0.004 || (!K_ADD && c.a >= 0.98)) { discard; }
    var out = k_write(c);
    if (K_ADD) { out.a = min(max(out.r, max(out.g, out.b)), 1.0); }
    return out;
}
