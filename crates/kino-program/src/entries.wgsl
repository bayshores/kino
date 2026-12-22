//@ full
@vertex
fn vs_full(@builtin(vertex_index) v: u32) -> @builtin(position) vec4f {
    return vec4f(f32((v << 1u) & 2u) * 2.0 - 1.0, 1.0 - f32(v & 2u) * 2.0, 0.0, 1.0);
}
//@ paint
@fragment
fn fs_paint(@builtin(position) at: vec4f) -> @location(0) vec4f {
    k_begin();
    let uv = k_local(at.xy * k_u.res.zw);
    let c = paint(uv);
    return k_write(c) * k_cover(uv);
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
//@ dots
struct KDotOut {
    @builtin(position) at: vec4f,
    @location(0) q: vec2f,
    @location(1) @interpolate(flat) color: vec4f,
    @location(2) @interpolate(flat) home: vec3f,
    @location(3) @interpolate(flat) look: vec4f,
}
@vertex
fn vs_dots(@builtin(vertex_index) v: u32, @builtin(instance_index) n: u32) -> KDotOut {
    k_begin();
    var corners = array<vec2f, 6>(vec2f(-0.5, -0.5), vec2f(0.5, -0.5), vec2f(-0.5, 0.5),
                                  vec2f(-0.5, 0.5), vec2f(0.5, -0.5), vec2f(0.5, 0.5));
    let q = corners[v];
    let shade = vec2f(f32(n % 4096u) + 0.5, f32(n / 4096u) + 17.0 + seed);
    let columns = u32(k_u.shape.x);
    let grid = k_u.shape.xy;
    var d: Dot;
    d.index = f32(n);
    d.id = k_hash(shade);
    d.pick = k_hash3(shade + vec2f(3.7, 51.3));
    d.home = (vec2f(f32(n % columns), f32(n / columns)) + 0.5) / grid;
    if (K_INK) { d.home = k_spot(fract(d.id + f32(n) * 0.61803399)); }
    d.shot = 0.0;
    d.color = k_shown(d.shot, k_canvas(d.home));
    d.pos = k_flat(d.home);
    d.size = size.x / grid.x;
    d.stretch = vec2f(1.0, (size.y / grid.y) / d.size);
    d.turn = vec3f(0.0);
    d.round = select(0.0, 1.0, K_INK);
    d.image = select(1.0, 0.0, K_INK);
    d.fade = 1.0;
    d = scatter(d);
    var out: KDotOut;
    out.q = q;
    out.color = vec4f(d.color.rgb, d.color.a * clamp(d.fade, 0.0, 1.0));
    out.home = vec3f(d.home, d.shot);
    out.look = vec4f(d.round, d.image, clamp(d.fade, 0.0, 1.0), 3.0 / max(d.size * k_u.misc.y, 0.5));
    let corner = k_turn(vec3f(q * d.size * d.stretch, 0.0), d.turn);
    out.at = k_project(d.pos + corner);
    let hidden = d.fade <= 0.002 || d.size <= 0.0 || (d.image < 0.5 && d.color.a <= 0.004);
    if (hidden || out.at.w <= 0.02) { out.at = vec4f(2.0, 2.0, 2.0, 1.0); }
    return out;
}
fn k_dot_color(in: KDotOut) -> vec4f {
    var c = in.color;
    if (in.look.y > 0.5) {
        c = k_shown(in.home.z, k_canvas(in.home.xy + in.q / k_u.shape.xy));
        c.a *= in.look.z;
    }
    let r = length(in.q) * 2.0;
    if (in.look.x > 1.5) {
        c.a *= exp(-4.5 * r * r) * smoothstep(1.0, 0.8, r);
    } else if (in.look.x > 0.0) {
        let edge_at = mix(1.4143, 1.0, clamp(in.look.x, 0.0, 1.0));
        let soft_by = clamp(in.look.w, 0.02, 0.9);
        c.a *= 1.0 - smoothstep(edge_at - soft_by, edge_at, r);
    }
    return c;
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
