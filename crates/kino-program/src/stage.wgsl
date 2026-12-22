//@ all
// Light, focus and shutter (see light.rs and kino-render-gpu's stage.rs). Lines that end in a
// `//+name` mark are there only when the program asks for that part.
struct KStage {
    // the shadow map on the layer's plane: its corner and its size, scene units
    map: vec4f,
    // the map's lowest z, how high it reaches, scene units a texel, the widest soft edge
    span: vec4f,
    // the z in focus, blur in pixels far behind it, the widest blur in pixels; which part is
    // drawn: 0 all, 1 behind the focus, 2 in focus, 3 nearer
    focus: vec4f,
    // half the time the shutter is open and where in it this draw is, both in seconds
    open: vec4f,
}
@group(3) @binding(0) var<uniform> k_stage: KStage;
// Depths from the sun. The fifth level holds the highest thing on and around each part of it.
@group(3) @binding(1) var k_map: texture_depth_2d;
@group(3) @binding(2) var k_map_samp: sampler_comparison;

// A place seen from the light, slid along its rays onto the layer's plane: where on the map
// (0..1), and how high.
fn k_on_map(p: vec3f) -> vec3f {
    let flat_at = p.xy - K_SUN.xy / K_SUN.z * p.z;
    return vec3f((flat_at - k_stage.map.xy) / k_stage.map.zw, (p.z - k_stage.span.x) / k_stage.span.y);
}
fn k_cast_at(p: vec3f) -> vec4f {
    let m = k_on_map(p);
    // What is above the map still casts, from its top.
    return vec4f(m.x * 2.0 - 1.0, 1.0 - m.y * 2.0, max(1.0 - m.z, 0.0), 1.0);
}
// See-through things block a share of the light's rays, in an even 4 by 4 pattern.
fn k_blocks(alpha: f32, at: vec2f) -> bool {
    let p = vec2u(at);
    let a = p.x ^ p.y;
    let rank = ((a & 1u) << 3u) | ((p.y & 1u) << 2u) | (a & 2u) | ((p.y & 2u) >> 1u);
    return alpha > (f32(rank) + 0.5) / 16.0;
}
// An even turn for each pixel, the same whenever the frame is drawn.
fn k_spread(at: vec2f) -> f32 { return 6.2831853 * fract(52.9829189 * fract(dot(floor(at), vec2f(0.06711056, 0.00583715)))); }

// How much of the sun is hidden at `p` on something that faces `n`.
fn k_hidden(p: vec3f, n: vec3f, at: vec2f, taps: i32) -> f32 {
    let m = k_on_map(p);
    let rim = min(min(m.x, m.y), min(1.0 - m.x, 1.0 - m.y));
    if (!(rim > 0.0) || m.z <= 0.0) { return 0.0; }
    // How its own height changes over the map, so a slope does not darken itself.
    var slope = -n.xy * K_SUN.z / max(dot(n, K_SUN), 0.2);
    slope *= min(1.0, 4.0 / max(length(slope), 1e-4));
    let texel = k_stage.span.z;
    let lift = texel * (1.0 + 1.2 * length(slope));
    let wide = (0.02 + 0.5 * K_SOFT) / K_SUN.z;
    let top = 1.0 - textureLoad(k_map, vec2i(m.xy * vec2f(textureDimensions(k_map, 4))), 4);
    let most = k_stage.span.x + (top + 0.002) * k_stage.span.y - p.z;
    if (most <= lift) { return 0.0; }
    let widest = clamp(most * wide, 1.5 * texel, k_stage.span.w);
    let first = k_spread(at);
    let grid = vec2f(textureDimensions(k_map));
    // Which things are in the way, and how far above.
    var gap = 0.0;
    var found = 0.0;
    for (var i = 0; i < 24; i++) {
        let t = (f32(i) + 0.5) / 24.0;
        let a = first + f32(i) * 2.39996323;
        let o = vec2f(cos(a), sin(a)) * sqrt(t * sqrt(t)) * widest;
        let stored = textureLoad(k_map, vec2i(clamp(m.xy + o / k_stage.map.zw, vec2f(0.0), vec2f(0.9999)) * grid), 0);
        let above = k_stage.span.x + (1.0 - stored) * k_stage.span.y - (p.z + dot(slope, o));
        if (above > lift && length(o) <= above * wide + 1.5 * texel) { gap += above; found += 1.0; }
    }
    if (found < 0.5) { return 0.0; }
    let reach = clamp(gap / found * wide, 1.3 * texel, widest);
    var hidden = 0.0;
    for (var i = 0; i < taps; i++) {
        let a = first + f32(i) * 2.39996323;
        let o = vec2f(cos(a), sin(a)) * sqrt((f32(i) + 0.5) / f32(taps)) * reach;
        let own = (p.z + dot(slope, o) + lift - k_stage.span.x) / k_stage.span.y;
        hidden += 1.0 - textureSampleCompareLevel(k_map, k_map_samp, m.xy + o / k_stage.map.zw, 1.0 - own);
    }
    return hidden / f32(taps) * smoothstep(0.0, 0.02, rim) * smoothstep(0.0, 0.04, m.z);
}
// `color` of something at `p` that faces `n`, darkened where the sun does not reach it.
fn k_in_shadow(color: vec3f, p: vec3f, n: vec3f, at: vec2f) -> vec3f {
    let toward = smoothstep(0.0, 0.3, dot(n, K_SUN)); //+shadow
    if (toward > 0.0) { return color * (1.0 - K_SHADOW * toward * k_hidden(p, n, at, 20)); } //+shadow
    return color;
}

// Blur in pixels at a height, above 0 nearer than the focus, and how much this pixel is the one
// that decides it.
fn k_blur(z: f32, alpha: f32) -> vec4f {
    let far = max(k_u.shape.z - z, 1.0);
    let sharp = max(k_u.shape.z - k_stage.focus.x, 1.0);
    let blur = clamp(k_stage.focus.y * (sharp - far) / far, -k_stage.focus.z, k_stage.focus.z);
    let sure = smoothstep(0.02, 0.2, alpha);
    return vec4f(blur * sure, sure, 0.0, sure);
}

// What a program's pixel is: its color, where it is, and its own depth.
struct KLook {
    color: vec4f,
    at: vec3f,
}
// How much of something at a height belongs to the part drawn now. One part fades into the next.
// Solid things stay whole in the one behind, so no gap opens between the two.
fn k_part(z: f32, solid: bool) -> f32 {
    let blur = k_blur(z, 1.0).x;
    let sharp = smoothstep(-2.5, -0.75, blur);
    let near = smoothstep(0.75, 2.5, blur);
    if (k_stage.focus.w > 2.5) { return near; }
    if (k_stage.focus.w > 1.5) { return sharp * select(1.0 - near, f32(blur < 2.5), solid); }
    if (k_stage.focus.w > 0.5) { return select(1.0 - sharp, f32(blur < -0.75), solid); }
    return 1.0;
}
// Nothing at this height is drawn now: known before its light and shadow are worked out.
fn k_apart(z: f32) -> bool { return max(k_part(z, true), k_part(z, false)) <= 0.002; }
struct KDrawn {
    @location(0) color: vec4f,
    @location(1) blur: vec4f, //+focus
    @builtin(frag_depth) depth: f32, //+ball
}
fn k_drawn(color: vec4f, look: KLook, depth: f32) -> KDrawn {
    var out: KDrawn;
    out.color = color;
    out.blur = k_blur(look.at.z, look.color.a); //+focus
    out.depth = depth; //+ball
    return out;
}
// A flat thing that faces the viewer keeps its own color; turned, it catches less light or a
// little more.
fn k_turned(n: vec3f) -> f32 { return min(k_key(n) / k_key(vec3f(0.0, 0.0, 1.0)), 1.08); }
fn k_depth_of(p: vec3f) -> f32 {
    let at = k_project(p);
    return clamp(at.z / max(at.w, 1e-5), 0.0, 1.0);
}

// The layer's own plane, which only catches shadows.
struct KCaught {
    @location(0) color: vec4f,
    @location(1) blur: vec4f, //+focus
}
@vertex
fn vs_catch(@builtin(vertex_index) v: u32) -> @builtin(position) vec4f {
    return vec4f(f32(v & 1u) * 4.0 - 1.0, f32(v >> 1u) * 4.0 - 1.0, 1.0, 1.0);
}
@fragment
fn fs_catch(@builtin(position) at: vec4f) -> KCaught {
    k_slip = k_stage.open.y; //+shutter
    k_begin();
    var out: KCaught;
    let p = k_flat(k_local(at.xy * k_u.res.zw));
    var share = 1.0;
    share = k_part(0.0, false); //+focus
    if (share <= 0.002) { discard; }
    let dark = K_SHADOW * k_hidden(p, vec3f(0.0, 0.0, 1.0), at.xy, 64);
    if (dark <= 0.002) { discard; }
    out.color = vec4f(0.0, 0.0, 0.0, dark * share);
    out.blur = k_blur(0.0, dark); //+focus
    return out;
}
//@ dots
fn k_look(in: KDotOut) -> KLook {
    var look = KLook(k_dot_color(in), in.place);
    // Glows are light themselves.
    if (in.look.x > 1.5 || in.mid.w < 0.0 || look.color.a <= 0.004) { return look; }
    if (in.mid.w <= 0.0 && k_apart(look.at.z)) { return KLook(vec4f(0.0), look.at); } //+focus
    var n = in.facing; //+lit
    if (dot(n, vec3f(0.0, 0.0, k_u.shape.z) - in.place) < 0.0) { n = -n; } //+lit
    if (in.mid.w > 0.0) { //+ball
        let q = in.q * 2.0; //+ball
        n = vec3f(q, sqrt(max(1.0 - dot(q, q), 0.0))); //+ball
        look.at = in.mid.xyz + n * in.mid.w; //+ball
        if (k_apart(look.at.z)) { return KLook(vec4f(0.0), look.at); } //+ball
        look.color = vec4f(k_shade(look.color.rgb, n, K_ROUGH), look.color.a); //+ball
        look.color = vec4f(k_in_shadow(look.color.rgb, look.at, n, in.at.xy), look.color.a); //+ball
        return look; //+ball
    } //+ball
    look.color = vec4f(k_in_shadow(look.color.rgb * k_turned(n), look.at, n, in.at.xy), look.color.a); //+lit
    return look;
}
fn k_depth_here(in: KDotOut, look: KLook) -> f32 {
    if (in.mid.w > 0.0) { return k_depth_of(look.at); } //+ball
    return in.at.z;
}
@vertex
fn vs_cast(@builtin(vertex_index) v: u32, @builtin(instance_index) n: u32) -> KDotOut {
    k_slip = k_stage.open.y; //+shutter
    var out = k_dot_vertex(v, n);
    if (out.mid.w < 0.0 || out.look.x > 1.5) {
        out.at = vec4f(2.0, 2.0, 2.0, 1.0);
        return out;
    }
    var p = out.place;
    if (out.mid.w > 0.0) { //+ball
        let x = normalize(vec3f(K_SUN.z, 0.0, -K_SUN.x)); //+ball
        p = out.mid.xyz + (x * out.q.x + cross(K_SUN, x) * out.q.y) * 2.0 * out.mid.w; //+ball
    } //+ball
    out.at = k_cast_at(p);
    return out;
}
@fragment
fn fs_cast(in: KDotOut) {
    k_slip = k_stage.open.y; //+shutter
    k_begin();
    if (!k_blocks(k_dot_color(in).a, in.at.xy)) { discard; }
}
//@ surface
fn k_look(in: KMeshOut) -> KLook {
    var look = KLook(k_mesh_color(in), in.place);
    if (look.color.a <= 0.004) { return look; }
    if (k_apart(look.at.z)) { return KLook(vec4f(0.0), look.at); } //+focus
    look.color = vec4f(look.color.rgb * k_turned(normal), look.color.a); //+flat
    look.color = vec4f(k_in_shadow(look.color.rgb, look.at, normal, in.at.xy), look.color.a); //+lit
    return look;
}
fn k_depth_here(in: KMeshOut, look: KLook) -> f32 { return in.at.z; }
@vertex
fn vs_cast(@builtin(vertex_index) v: u32, @builtin(instance_index) n: u32) -> KMeshOut {
    k_slip = k_stage.open.y; //+shutter
    var out = k_mesh_vertex(v, n);
    out.at = k_cast_at(out.place);
    return out;
}
@fragment
fn fs_cast(in: KMeshOut) {
    k_slip = k_stage.open.y; //+shutter
    k_begin();
    if (!k_blocks(k_mesh_color(in).a, in.at.xy)) { discard; }
}
//@ all
@fragment
fn fs_stage_solid(in: KStageIn) -> KDrawn {
    k_slip = k_stage.open.y; //+shutter
    k_begin();
    let look = k_look(in);
    if (look.color.a < 0.98) { discard; }
    var share = 1.0;
    share = k_part(look.at.z, true); //+focus
    if (share <= 0.002) { discard; }
    return k_drawn(k_write(look.color) * share, look, k_depth_here(in, look));
}
@fragment
fn fs_stage_clear(in: KStageIn) -> KDrawn {
    k_slip = k_stage.open.y; //+shutter
    k_begin();
    let look = k_look(in);
    if (look.color.a <= 0.004 || (!K_ADD && look.color.a >= 0.98)) { discard; }
    var share = 1.0;
    share = k_part(look.at.z, false); //+focus
    if (share <= 0.002) { discard; }
    var out = k_write(look.color) * share;
    if (K_ADD) { out.a = min(max(out.r, max(out.g, out.b)), 1.0); }
    return k_drawn(out, look, k_depth_here(in, look));
}
@vertex
fn vs_stage(@builtin(vertex_index) v: u32, @builtin(instance_index) n: u32) -> KStageIn {
    k_slip = k_stage.open.y; //+shutter
    return k_stage_vertex(v, n);
}
//@ reach
// How many pixels a corner moves while the shutter is open, one point each into one pixel that
// keeps the largest.
struct KReach {
    @builtin(position) at: vec4f,
    @location(0) far: f32,
}
@vertex
fn vs_reach(@builtin(vertex_index) v: u32, @builtin(instance_index) n: u32) -> KReach {
    k_slip = -k_stage.open.x;
    let a = k_stage_vertex(v, n);
    k_slip = k_stage.open.x;
    let b = k_stage_vertex(v, n);
    var out = KReach(vec4f(0.0, 0.0, 0.0, 1.0), 0.0);
    if (k_shown_at(a.at) || k_shown_at(b.at)) {
        let far = length((a.at.xy / a.at.w - b.at.xy / b.at.w) * 0.5 * k_u.res.xy);
        // A dot that jumps across the picture starts again somewhere else: that is no motion.
        if (far < 0.5 * max(k_u.res.x, k_u.res.y)) { out.far = far; }
    }
    return out;
}
fn k_shown_at(at: vec4f) -> bool { return at.w > 0.02 && all(abs(at.xy) < vec2f(1.2 * at.w)); }
@fragment
fn fs_reach(in: KReach) -> @location(0) vec4f { return vec4f(in.far); }
