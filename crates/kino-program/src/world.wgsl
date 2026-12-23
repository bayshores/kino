//@ all
// A flat outline made `deep` thick around z 0; `side` is how far off the outline it is.
fn k_plate(side: f32, z: f32, deep: f32) -> f32 {
    let d = vec2f(side, abs(z) - deep * 0.5);
    return min(max(d.x, d.y), 0.0) + length(max(d, vec2f(0.0)));
}
// How far something is from an outline that is `side` away at the frame's rim, `out` beyond that rim.
fn k_beyond(side: f32, out: f32) -> f32 { return select(side, length(vec2f(max(side, 0.0), out)), out > 0.0); }
// The outline of an input as a solid thing around 0, its box `wide` across.
fn k_input_plate(n: i32, p: vec3f, wide: f32, deep: f32) -> f32 {
    let scene = k_scene();
    // In a place an input is drawn as large as the frame allows, from the top left corner.
    let drawn = k_canvas_in(n, vec2f(1.0)) * scene;
    let larger = drawn.x / max(wide, 1e-3);
    let c = (p.xy * larger + drawn * 0.5) / scene;
    let q = clamp(c, vec2f(0.002), vec2f(0.998));
    let one = 0.8 / vec2f(textureDimensions(k_rims));
    let near = k_rim(n, q - one) + k_rim(n, q + one) + k_rim(n, q + one * vec2f(1.0, -1.0)) + k_rim(n, q + one * vec2f(-1.0, 1.0));
    return k_plate(k_beyond(near * 0.25, length((c - q) * scene)) / larger, p.z, deep);
}
// A drawn place with real depth: the program says how far any point is from the nearest solid
// thing (`solid`), and kino sends a ray through every pixel, lights what it meets and smooths the
// edges. Points are in scene pixels: x right, y down, z away from the viewer, as layers stand in
// front of a camera.
struct KCard {
    // the corner of a layer that stands in the place, and how much of it shows
    corner: vec4f,
    // from the corner along its top and along its left side
    right: vec4f,
    down: vec4f,
    // where it lies in its picture: the corner and the size, 0..1
    shown: vec4f,
}
struct KWorld {
    // the eye, and how far in front of it a pixel is as large as a scene pixel
    eye: vec4f,
    right: vec4f,
    down: vec4f,
    ahead: vec4f,
    // more rays for a pixel on an edge, the number of its first ray, layers that stand in it, how wide a pixel gets
    // for each unit away
    more: vec4f,
    cards: array<KCard, 8>,
    // the layer that `fs_world_veil` puts into the place: a point on it and the way it faces
    plane_at: vec4f,
    plane_faces: vec4f,
}
@group(1) @binding(0) var<uniform> k_world: KWorld;
// which way each pixel's surface looks and how far away it is (below 0: nothing there)
@group(1) @binding(1) var k_ground: texture_2d<f32>;
// the finished picture, before its edges are smoothed; for `fs_world_veil` the layer alone
@group(1) @binding(2) var k_drawn: texture_2d<f32>;
@group(1) @binding(3) var k_cards: texture_2d_array<f32>;

// What the eye meets, given to `look`.
struct Spot {
    // where it is, which way the surface looks, which way the eye looks at it, how far away it is
    pos: vec3f,
    normal: vec3f,
    dir: vec3f,
    far: f32,
    // what `skin` gave
    color: vec3f,
    shine: f32,
    // sunlight that reaches it, 0..1: how squarely it looks at the sun, less what is in the way
    sun: f32,
    // the same without anything in the way, and how much of the sky is open above it, 0..1
    facing: f32,
    open: f32,
    // the light of the sky on it, and what it mirrors
    sky: vec3f,
    mirror: vec3f,
}

var<private> k_sun: vec3f;
var<private> k_pix: vec2f;
// 0 for what the eye sees itself, 1 for what is seen in a mirror
var<private> k_bounce: i32;
// The way a ray goes, and how far it may go before `every` begins another cell: what stands in the
// next one is not known here, so a step over the border could pass right through it.
var<private> k_way: vec3f;
var<private> k_border: f32;

fn k_ahead_of(from_at: vec3f, dir: vec3f, t: f32) -> f32 {
    k_way = dir;
    k_border = 1e9;
    return solid(from_at + dir * t);
}
fn k_step(near: f32, least: f32) -> f32 { return min(max(near, least), max(k_border, 0.0) + least); }

fn k_wide_at(far: f32) -> f32 { return max(far, 1.0) * k_world.more.w; }
fn k_ray(at: vec2f) -> vec3f {
    let q = (at - k_u.res.xy * 0.5) / k_u.misc.y;
    return normalize(k_world.right.xyz * q.x + k_world.down.xyz * q.y + k_world.ahead.xyz * k_world.eye.w);
}
// Where in its pixel ray number `n` goes: the first through the middle, the others spread evenly.
fn k_in_pixel(n: f32) -> vec2f {
    return select(vec2f(0.0), fract(vec2f(n * 0.7548777, n * 0.5698403)) - 0.5, n > 0.0);
}
fn k_start() {
    k_begin();
    k_fresh();
    k_sun = k_sun_now();
    k_bounce = 0;
}
// The turns a ray gets for the rest of its way when its own are used up, and whether one needed them.
const K_LONG_TURNS: i32 = 96;
var<private> k_short: bool;
// How far along the ray something solid is, below 0 when nothing is. `wide` is how much a miss
// may be for each unit gone.
fn k_march(from_at: vec3f, dir: vec3f, first: f32, most: f32, turns: i32, wide: f32) -> f32 {
    var t = first;
    var grows = 0.0;
    for (var i = 0; i < turns + K_LONG_TURNS; i++) {
        let near = k_ahead_of(from_at, dir, t);
        let close = max(t, 1.0) * wide;
        if (near < close) { return max(t + min(near, 0.0), first * 0.5); }
        if (i == turns) {
            // The rest of the way goes in steps that grow with the distance, so that every ray ends
            // on something or in the sky.
            k_short = true;
            grows = pow(most / max(t, 1.0), 1.0 / f32(K_LONG_TURNS)) - 1.0;
        }
        t += max(k_step(near * K_STRIDE, close), max(t, 1.0) * grows);
        if (t > most) { return -1.0; }
    }
    return -1.0;
}
// The same, ending right on the surface: at a low angle a march stops well short of it, and what
// `skin` reads there would be off.
fn k_reached(from_at: vec3f, dir: vec3f, first: f32, turns: i32, wide: f32) -> f32 {
    var t = k_march(from_at, dir, first, K_FAR, turns, wide);
    if (t <= 0.0) { return t; }
    for (var i = 0; i < 2; i++) {
        let step_on = max(t, 1.0) * wide;
        let near = solid(from_at + dir * t);
        let falls = (near - solid(from_at + dir * (t + step_on))) / step_on;
        if (falls > 0.002) { t += clamp(near / falls, -20.0 * step_on, 20.0 * step_on); }
    }
    return max(t, first * 0.5);
}
// Where a ray that begins inside something comes out of it, so an eye that passes through a wall
// sees what is behind it.
fn k_out_of(from_at: vec3f, dir: vec3f, wide: f32) -> f32 {
    var t = 1.0;
    for (var i = 0; i < 80; i++) {
        let deep = -solid(from_at + dir * t);
        // Clear of the surface, or the ray would end on the side it came out of.
        if (deep <= -4.0 * t * wide) { return t; }
        t += max(deep, 2.0 + 4.0 * t * wide);
        if (t > K_FAR) { break; }
    }
    return -1.0;
}
// How far the eye sees along a ray before it meets something; under 0 when it never does.
fn k_eye_meets(dir: vec3f) -> f32 {
    let wide = k_world.more.w * 0.5;
    let first = k_out_of(k_world.eye.xyz, dir, wide);
    if (first < 0.0) { return -1.0; }
    return k_reached(k_world.eye.xyz, dir, first, 260, wide);
}
fn k_normal_at(p: vec3f, wide: f32) -> vec3f {
    let e = max(wide * 0.6, 0.02);
    var n = vec3f(0.0);
    for (var i = 0; i < 4; i++) {
        let way = vec3f(f32(((i + 3) >> 1u) & 1), f32((i >> 1u) & 1), f32(i & 1)) * 2.0 - 1.0;
        n += way * solid(p + way * e);
    }
    return n / max(length(n), 1e-9);
}
// What a ray meets among the layers that stand in the place: a plain color, premultiplied and in
// linear light, and how far away it is.
fn k_card_on(p: vec3f, dir: vec3f, most: f32, soft: f32) -> vec4f {
    var seen = vec4f(0.0);
    var nearest = most;
    let count = i32(k_world.more.z);
    for (var i = 0; i < count; i++) {
        let card = k_world.cards[i];
        let n = cross(card.right.xyz, card.down.xyz);
        let slant = dot(dir, n);
        if (abs(slant) < 1e-6 * length(n)) { continue; }
        let t = dot(card.corner.xyz - p, n) / slant;
        if (t <= 0.5 || t >= nearest) { continue; }
        let q = p + dir * t - card.corner.xyz;
        let long = vec2f(length(card.right.xyz), length(card.down.xyz));
        let uv = vec2f(dot(q, card.right.xyz), dot(q, card.down.xyz)) / (long * long);
        let blur = soft * t / long;
        if (any(uv < -blur) || any(uv > 1.0 + blur)) { continue; }
        var sum = vec4f(0.0);
        let taps = select(1, 12, soft > 0.0);
        for (var k = 0; k < taps; k++) {
            let a = f32(k) * 2.39996323;
            let o = vec2f(cos(a), sin(a)) * sqrt((f32(k) + 0.5) / 12.0) * blur * f32(taps > 1);
            let c = uv + o;
            let inside = f32(all(c > vec2f(0.0)) && all(c < vec2f(1.0)));
            sum += textureSampleLevel(k_cards, k_samp, card.shown.xy + c * card.shown.zw, i, 0.0) * inside;
        }
        sum *= card.corner.w / f32(taps);
        if (soft > 0.0) {
            // A shadow adds up everything in the way.
            seen = max(seen, sum);
        } else if (sum.a > 0.3) {
            seen = sum;
            nearest = t;
        }
    }
    if (k_u.misc.z < 0.5 && soft <= 0.0 && seen.a > 0.0) { seen = vec4f(k_curve_in(seen.rgb / seen.a) * seen.a, seen.a); }
    return seen;
}
// How much of what is `most` away in that direction can be seen from `p`, with a soft edge.
fn k_open_way(p: vec3f, dir: vec3f, most: f32, soft: f32) -> f32 {
    let sharp = mix(90.0, 3.0, sqrt(clamp(soft, 0.0, 1.0)));
    var open = 1.0;
    var t = 1.0;
    for (var i = 0; i < 72; i++) {
        let near = k_ahead_of(p, dir, t);
        open = min(open, sharp * near / t);
        if (open < 0.004) { return 0.0; }
        t += min(k_step(near * K_STRIDE, 0.6 + t * 0.012), 600.0);
        if (t > most) { break; }
    }
    let s = clamp(open, 0.0, 1.0);
    return s * s * (3.0 - 2.0 * s) * (1.0 - k_card_on(p, dir, most, max(1.0 / sharp, 0.003)).a);
}
// How open a place is around `n`: 1 in the open, 0 in a deep corner.
fn k_openness(p: vec3f, n: vec3f) -> f32 {
    var shut = 0.0;
    var weight = 0.55;
    for (var i = 1; i <= 5; i++) {
        let away = 5.0 * f32(i * i);
        shut += max(away - solid(p + n * away), 0.0) / away * weight;
        weight *= 0.62;
    }
    return clamp(1.0 - shut, 0.0, 1.0);
}
// The same for the layers that stand in the place: the ground is darker right at their feet.
fn k_beside_cards(p: vec3f, n: vec3f) -> f32 {
    var open = 1.0;
    let count = i32(k_world.more.z);
    for (var i = 0; i < count; i++) {
        let card = k_world.cards[i];
        let tall = min(length(card.down.xyz), length(card.right.xyz));
        let faces = normalize(cross(card.right.xyz, card.down.xyz));
        let away = dot(card.corner.xyz - p, faces);
        if (abs(away) > tall * 0.4) { continue; }
        let to_it = faces * select(-1.0, 1.0, away > 0.0);
        let shut = k_card_on(p - to_it * 1.0, normalize(to_it + n * 0.8), tall * 0.5, 0.35).a;
        open *= 1.0 - 0.7 * shut * (1.0 - abs(away) / (tall * 0.4));
    }
    return open;
}
// The light of the sky on something that looks along `n`.
fn k_sky_on(n: vec3f) -> vec3f {
    if (!K_HAS_SKY) { return vec3f(0.42); }
    var sum = vec3f(0.0);
    for (var i = 0; i < 4; i++) {
        // Right along `n`, above it, and to both sides.
        let side = f32(i > 1) * select(-1.0, 1.0, i > 2);
        let s = sky(normalize(n + vec3f(side, -1.1 * f32(i == 1) - 0.45 * f32(i > 1) - 1e-3, side * 0.55)));
        sum += mix(vec3f(0.42), k_curve_in(clamp(s.rgb, vec3f(0.0), vec3f(1.0))), clamp(s.a, 0.0, 1.0));
    }
    return sum * 0.25;
}
fn k_meet(p: vec3f, n0: vec3f, dir: vec3f, far: f32) -> Spot {
    // A side that looks away from the eye is a wrinkle of `solid`, not a side.
    let turned = n0 - dir * max(dot(n0, dir), 0.0) * 1.001;
    // Where `solid` is the same all around there is no side to see: it looks back at the eye.
    let n = select(-dir, turned / max(length(turned), 1e-9), dot(turned, turned) > 1e-12);
    let off = p + n * (k_wide_at(far) * 1.5 + 0.4);
    let own = skin(p, n);
    var s: Spot;
    s.pos = p;
    s.normal = n;
    s.dir = dir;
    s.far = far;
    s.color = own.rgb;
    s.shine = clamp(own.a, 0.0, 1.0);
    s.facing = clamp(dot(n, k_sun), 0.0, 1.0);
    s.sun = s.facing;
    if (K_SHADOW > 0.0 && s.facing > 0.0) { s.sun *= mix(1.0, k_open_way(off, k_sun, K_FAR, K_SOFT), K_SHADOW); }
    s.open = k_openness(p, n) * k_beside_cards(p, n);
    s.sky = k_curve_out(k_sky_on(n));
    s.mirror = s.sky;
    return s;
}
fn k_looked(s: Spot) -> vec3f { return look(s).rgb; }
// What is seen from `p` along `dir` in something that mirrors.
fn k_mirrored(p: vec3f, dir: vec3f, gone: f32) -> vec3f {
    let wide = k_world.more.w * 2.0;
    let t = k_reached(p, dir, 1.0, 96, wide);
    let above = sky(dir);
    var c = mix(vec3f(0.42), k_curve_in(above.rgb), clamp(above.a, 0.0, 1.0));
    if (t > 0.0) {
        k_bounce = 1;
        let at = p + dir * t;
        let there = k_meet(at, k_normal_at(at, wide * max(t, 1.0)), dir, gone + t);
        c = mix(k_curve_in(k_looked(there)), c, k_hazed(gone + t));
        k_bounce = 0;
    }
    let card = k_card_on(p, dir, select(K_FAR, t, t > 0.0), 0.0);
    return k_curve_out(c * (1.0 - card.a) + card.rgb);
}
fn k_hazed(far: f32) -> f32 {
    if (K_HAZE <= 0.0) { return 0.0; }
    let q = far / K_HAZE;
    return 1.0 - exp(-q * sqrt(q));
}
// Everything one ray sees: a plain color, and how much of it hides what is behind the layer.
fn k_view(dir: vec3f, met: vec4f) -> vec4f {
    let eye = k_world.eye.xyz;
    let above = sky(dir);
    let above_a = clamp(above.a, 0.0, 1.0);
    // Linear light, premultiplied.
    var c = vec4f(k_curve_in(above.rgb) * above_a, above_a);
    if (met.w > 0.0) {
        let p = eye + dir * met.w;
        var s = k_meet(p, met.xyz, dir, met.w);
        if (s.shine > 0.004) {
            s.mirror = k_mirrored(p + s.normal * (k_wide_at(met.w) * 1.5 + 0.4), reflect(dir, s.normal), met.w);
        }
        let shown = look(s);
        let a = clamp(shown.a, 0.0, 1.0);
        let near = vec4f(k_curve_in(shown.rgb) * a, a) + c * (1.0 - a);
        c = mix(near, c, k_hazed(met.w));
    }
    if (K_HAS_AIR) { c = k_through_air(eye, dir, select(K_FAR, met.w, met.w > 0.0), c); }
    if (c.a <= 1e-4) { return vec4f(0.0); }
    return vec4f(k_curve_out(c.rgb / c.a), c.a);
}
// What hangs in the air on the way, the nearest first: more looks where it is near.
fn k_through_air(eye: vec3f, dir: vec3f, most: f32, back: vec4f) -> vec4f {
    var sum = vec4f(0.0);
    var clear = 1.0;
    let end = min(most, K_AIR_FAR);
    let shift = fract(52.9829189 * fract(dot(floor(k_pix), vec2f(0.06711056, 0.00583715))));
    var last = 0.0;
    for (var i = 0; i < 56; i++) {
        let q = (f32(i) + 1.0) / 56.0;
        let next = end * q * (0.35 + 0.65 * q);
        let here = air(eye + dir * mix(last, next, shift));
        let thick = max(here.a, 0.0) * (next - last) * 0.01;
        if (thick > 0.0) {
            let a = 1.0 - exp(-thick);
            sum += vec4f(k_curve_in(max(here.rgb, vec3f(0.0))), 1.0) * a * clear;
            clear *= 1.0 - a;
            if (clear < 0.01) { break; }
        }
        last = next;
    }
    return sum + back * clear;
}

@fragment
fn fs_world_ray(@builtin(position) at: vec4f) -> @location(0) vec4f {
    k_start();
    k_pix = at.xy + k_in_pixel(k_world.more.y);
    let dir = k_ray(k_pix);
    let t = k_eye_meets(dir);
    if (K_SHOW_CUT && k_short) { return vec4f(9.0, 0.0, 0.0, t); }
    if (t <= 0.0) { return vec4f(0.0, 0.0, 0.0, -1.0); }
    return vec4f(k_normal_at(k_world.eye.xyz + dir * t, k_wide_at(t)), t);
}
@fragment
fn fs_world(@builtin(position) at: vec4f) -> @location(0) vec4f {
    k_start();
    k_pix = at.xy + k_in_pixel(k_world.more.y);
    let met = textureLoad(k_ground, vec2i(at.xy), 0);
    if (K_SHOW_CUT && met.x > 2.0) { return vec4f(1.0, 1.0, 0.0, 1.0); }
    let c = k_view(k_ray(k_pix), met);
    if (K_SHOW_CUT && k_spent > K_MOST_WORK) { return vec4f(1.0, 0.0, 1.0, 1.0); }
    return k_write(c);
}
// Pixels that differ from the ones beside them are drawn again with several rays.
@fragment
fn fs_world_smooth(@builtin(position) at: vec4f) -> @location(0) vec4f {
    let here = vec2i(at.xy);
    let last = vec2i(k_u.res.xy) - 1;
    let own = textureLoad(k_drawn, here, 0);
    var low = own;
    var high = own;
    for (var i = 0; i < 4; i++) {
        let way = select(vec2i(0, 1), vec2i(1, 0), i < 2) * select(1, -1, (i & 1) == 1);
        let one = textureLoad(k_drawn, clamp(here + way, vec2i(0), last), 0);
        low = min(low, one);
        high = max(high, one);
    }
    let gap = (high - low) / (0.35 + 0.65 * clamp(high, vec4f(0.0), vec4f(4.0)));
    // A faint step needs fewer rays than a hard edge: rough ground is all faint steps.
    let rays = i32(min(max(max(gap.x, gap.y), max(gap.z, gap.w)) * 20.0, k_world.more.x));
    if (rays < 1) { return own; }
    var sum = own;
    var done = 1;
    while (done <= rays && (done == 1 || k_spent / u32(done - 1) * u32(done) < K_MOST_WORK)) {
        k_start();
        k_pix = at.xy + k_in_pixel(k_world.more.y + f32(done));
        let dir = k_ray(k_pix);
        let t = k_eye_meets(dir);
        var met = vec4f(0.0, 0.0, 0.0, -1.0);
        if (t > 0.0) { met = vec4f(k_normal_at(k_world.eye.xyz + dir * t, k_wide_at(t)), t); }
        sum += k_write(k_view(dir, met));
        done += 1;
    }
    if (K_SHOW_CUT && k_spent > K_MOST_WORK) { return vec4f(1.0, 0.0, 1.0, 1.0); }
    return sum / f32(done);
}

// A flat layer that stands in the place: the shade of what is between it and the sun, a little of
// the color of the light, and the haze and the air in front of it.
@fragment
fn fs_world_veil(@builtin(position) at: vec4f) -> @location(0) vec4f {
    let own = textureLoad(k_drawn, vec2i(at.xy), 0);
    if (own.a <= 0.0) { discard; }
    k_start();
    k_pix = at.xy;
    let eye = k_world.eye.xyz;
    let dir = k_ray(at.xy);
    let faces = k_world.plane_faces.xyz;
    let slant = dot(dir, faces);
    let far = dot(k_world.plane_at.xyz - eye, faces) / select(slant, 1e-6, abs(slant) < 1e-6);
    if (far <= 0.0) { return own; }
    var c = own.rgb / own.a;
    if (k_u.misc.z < 0.5) { c = k_curve_in(c); }
    if (K_SHADOW > 0.0) {
        let p = eye + dir * far;
        let shade = mix(1.0, k_open_way(p + k_sun * 6.0, k_sun, K_FAR, K_SOFT), K_SHADOW);
        let above = k_curve_in(k_sky_on(-dir)) * 0.75;
        let full = K_SUN_COLOR * 0.95 + above;
        let tint = full / max(dot(full, vec3f(0.2126, 0.7152, 0.0722)), 1e-4);
        c *= (K_SUN_COLOR * 0.95 * shade + above) / max(full, vec3f(1e-4)) * mix(vec3f(1.0), tint, 0.35);
    }
    let behind = sky(dir);
    c = mix(c, k_curve_in(behind.rgb), k_hazed(far) * clamp(behind.a, 0.0, 1.0));
    if (K_HAS_AIR) { c = k_through_air(eye, dir, far, vec4f(c, 1.0)).rgb; }
    if (k_u.misc.z < 0.5) { c = clamp(k_curve_out(c), vec3f(0.0), vec3f(1.0)); }
    return vec4f(c * own.a, own.a);
}

//@ sky
fn sky(dir: vec3f) -> vec4f { return vec4f(0.0); }
//@ air
fn air(p: vec3f) -> vec4f { return vec4f(0.0); }
//@ skin
fn skin(p: vec3f, n: vec3f) -> vec4f { return vec4f(0.78, 0.78, 0.78, 0.0); }
//@ look
fn look(s: Spot) -> vec4f { return daylight(s); }

//# daylight
// The look a program gets when it has none of its own: sun, sky and mirror in real light.
fn daylight(s: Spot) -> vec4f {
    let own = k_curve_in(max(s.color, vec3f(0.0)));
    let glance = pow(1.0 - clamp(-dot(s.dir, s.normal), 0.0, 1.0), 5.0);
    let spread = s.shine * s.shine;
    var c = own * (K_SUN_COLOR * s.sun * 0.95 + k_curve_in(s.sky) * s.open * 0.75) * (1.0 - 0.9 * spread);
    c += k_curve_in(s.mirror) * mix(vec3f(1.0), own, spread) * mix(s.shine * (0.06 + 0.94 * glance), 1.0, spread) * mix(0.4 + 0.6 * s.open, 1.0, spread);
    let half_way = normalize(k_sun - s.dir);
    c += K_SUN_COLOR * s.sun * s.shine * pow(clamp(dot(s.normal, half_way), 0.0, 1.0), mix(20.0, 900.0, spread)) * (0.5 + 2.0 * spread);
    // Bright light bends over instead of being cut off flat; an HDR scene keeps all of it.
    if (k_u.misc.z < 0.5) { c = select(c, 1.0 - 0.25 * exp(-(c - 0.75) * 4.0), c > vec3f(0.75)); }
    return vec4f(k_curve_out(c), 1.0);
}
//# sunlit
// How much of the sun reaches `p`, 0..1, wherever it is.
fn sunlit(p: vec3f) -> f32 { return k_open_way(p, k_sun, K_FAR, K_SOFT); }
//# to_sun
fn to_sun() -> vec3f { return k_sun; }
//# sees
// How much of place `b` can be seen from place `a`, 0..1: 0 when something solid is between them.
fn sees(a: vec3f, b: vec3f) -> f32 {
    let way = b - a;
    let long = length(way);
    if (long < 1.0) { return 1.0; }
    return k_open_way(a, way / long, long, K_SOFT);
}
//# outline
// 1 where an edge or a crease lies within `width` scene pixels of here, for drawn lines.
fn outline(width: f32) -> f32 {
    if (k_bounce > 0) { return 0.0; }
    let last = vec2i(k_u.res.xy) - 1;
    let own_at = clamp(vec2i(k_pix), vec2i(0), last);
    let own = textureLoad(k_ground, own_at, 0);
    let p = k_world.eye.xyz + k_ray(k_pix) * own.w;
    let reach = max(width * 0.5 * k_u.misc.y, 0.75);
    var most = 0.0;
    for (var i = 0; i < 12; i++) {
        let a = f32(i) * 0.5235988;
        let at = clamp(vec2i(k_pix + vec2f(cos(a), sin(a)) * reach), vec2i(0), last);
        let there = textureLoad(k_ground, at, 0);
        if ((there.w > 0.0) != (own.w > 0.0)) { most += 1.0; continue; }
        if (own.w <= 0.0) { continue; }
        let q = k_world.eye.xyz + k_ray(vec2f(at) + 0.5 + k_in_pixel(k_world.more.y)) * there.w;
        // Off the plane this pixel lies on, or turned another way.
        let off = abs(dot(q - p, own.xyz)) / (max(length(q - p), k_wide_at(own.w)) + 1e-6);
        most += max(smoothstep(0.35, 0.7, off), smoothstep(0.25, 0.6, 1.0 - dot(own.xyz, there.xyz)));
    }
    return smoothstep(0.5, 3.0, most);
}
//# letters
// The layer's own letters or shape as a solid thing `deep` thick around z 0, where the layer is.
fn letters(p: vec3f, deep: f32) -> f32 {
    let scene = k_scene();
    let c = p.xy / scene;
    let q = clamp(c, vec2f(0.002), vec2f(0.998));
    // The outline is known in cells: the middle of a few of them has no steps on its sides.
    let one = 0.8 / vec2f(textureDimensions(k_edge));
    let near = textureSampleLevel(k_edge, k_samp, q - one, 0.0).x + textureSampleLevel(k_edge, k_samp, q + one, 0.0).x
        + textureSampleLevel(k_edge, k_samp, q + one * vec2f(1.0, -1.0), 0.0).x + textureSampleLevel(k_edge, k_samp, q + one * vec2f(-1.0, 1.0), 0.0).x;
    return k_plate(k_beyond(near * 0.25, length((c - q) * scene)), p.z, deep);
}
//# ball
fn ball(p: vec3f, r: f32) -> f32 { return length(p) - r; }
//# block
// A box `half` its size each way from the middle, its edges rounded by `r`.
fn block(p: vec3f, half: vec3f, r: f32) -> f32 { let q = abs(p) - half + r; return length(max(q, vec3f(0.0))) + min(max(q.x, max(q.y, q.z)), 0.0) - r; }
//# post
// An upright cylinder `tall` high from the middle each way.
fn post(p: vec3f, r: f32, tall: f32) -> f32 { let q = vec2f(length(p.xz) - r, abs(p.y) - tall); return min(max(q.x, q.y), 0.0) + length(max(q, vec2f(0.0))); }
//# ring
// A ring lying flat: `wide` from its middle to the middle of the tube, `r` the tube.
fn ring(p: vec3f, wide: f32, r: f32) -> f32 { return length(vec2f(length(p.xz) - wide, p.y)) - r; }
//# rod
// A round rod from `a` to `b`.
fn rod(p: vec3f, a: vec3f, b: vec3f, r: f32) -> f32 { let q = b - a; return length(p - a - q * clamp(dot(p - a, q) / max(dot(q, q), 1e-6), 0.0, 1.0)) - r; }
//# every
// The place in its own cell when everything repeats each `gap` pixels; a gap of 0 does not repeat.
fn every(p: vec3f, gap: vec3f) -> vec3f {
    let q = p - gap * round(p / max(gap, vec3f(1e-6))) * step(vec3f(1e-6), gap);
    let way = select(k_way, vec3f(1e-6), abs(k_way) < vec3f(1e-6));
    let ends = select(vec3f(1e9), (gap * 0.5 * sign(way) - q) / way, gap > vec3f(1e-6));
    k_border = min(k_border, min(ends.x, min(ends.y, ends.z)));
    return q;
}
//# cell_of
// Which cell that is, as whole numbers: use it to make each one different.
fn cell_of(p: vec3f, gap: vec3f) -> vec3f { return round(p / max(gap, vec3f(1e-6))) * step(vec3f(1e-6), gap); }
