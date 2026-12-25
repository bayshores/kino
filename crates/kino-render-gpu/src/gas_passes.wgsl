// A burst of hot gas over solid ground, worked out in a box of cells, step by step.
// y is up and cell 0 stands on the ground. Speeds are kept on the faces between cells: x of a cell
// is the speed through its left face, y through its lower one, z through its back one.

struct Settings {
    // seconds of this step, seconds since the start, seed, cells along a side
    step: vec4f,
    // the way to the light of the place
    sun: vec4f,
}
@group(0) @binding(0) var<uniform> u: Settings;
@group(0) @binding(1) var smooth_: sampler;
@group(0) @binding(2) var speed: texture_3d<f32>;
// x smoke, y heat, z fuel that bursts, w fuel that goes on burning in pockets
@group(0) @binding(3) var gas: texture_3d<f32>;
@group(0) @binding(4) var other: texture_3d<f32>;
@group(0) @binding(5) var out4: texture_storage_3d<rgba16float, write>;
@group(0) @binding(6) var from1: texture_3d<f32>;
@group(0) @binding(7) var right1: texture_3d<f32>;
@group(0) @binding(8) var out1: texture_storage_3d<r32float, write>;

// The box is this many units wide and high.
const SPAN: f32 = 2.4;
const BURN: f32 = 13.0;

fn hash3(p: vec3f) -> f32 {
    var q = fract(p * 0.1031);
    q += dot(q, q.zyx + 31.32);
    return fract((q.x + q.y) * q.z);
}
fn three(p: vec3f) -> vec3f {
    var q = fract(p * vec3f(0.1031, 0.1030, 0.0973));
    q += dot(q, q.yxz + 33.33);
    return fract((q.xxy + q.yxx) * q.zyx);
}
fn noise3(p: vec3f) -> f32 {
    let i = floor(p); let f = fract(p); let s = f * f * (3.0 - 2.0 * f); let e = vec2f(0.0, 1.0);
    return mix(
        mix(mix(hash3(i), hash3(i + e.yxx), s.x), mix(hash3(i + e.xyx), hash3(i + e.yyx), s.x), s.y),
        mix(mix(hash3(i + e.xxy), hash3(i + e.yxy), s.x), mix(hash3(i + e.xyy), hash3(i + e.yyy), s.x), s.y),
        s.z);
}
fn cells() -> f32 { return u.step.w; }
fn outside(id: vec3u) -> bool { return any(id >= vec3u(u32(cells()))); }
// a place in units from the middle of the ground
fn place(p: vec3f) -> vec3f { return (p / cells() - vec3f(0.5, 0.0, 0.5)) * SPAN; }

// Speeds at a place counted in cells.
fn flow(p: vec3f) -> vec3f {
    let n = cells();
    return vec3f(
        textureSampleLevel(speed, smooth_, (p + vec3f(0.5, 0.0, 0.0)) / n, 0.0).x,
        textureSampleLevel(speed, smooth_, (p + vec3f(0.0, 0.5, 0.0)) / n, 0.0).y,
        textureSampleLevel(speed, smooth_, (p + vec3f(0.0, 0.0, 0.5)) / n, 0.0).z);
}
fn before(p: vec3f) -> vec3f {
    let far = u.step.x * cells() / SPAN;
    return p - flow(p - flow(p) * far * 0.5) * far;
}

@compute @workgroup_size(4, 4, 4)
fn cs_still(@builtin(global_invocation_id) id: vec3u) {
    if (!outside(id)) { textureStore(out4, id, vec4f(0.0)); }
}
// The first moment: a few lumps of burning fuel.
@compute @workgroup_size(4, 4, 4)
fn cs_start(@builtin(global_invocation_id) id: vec3u) {
    if (outside(id)) { return; }
    let p = place(vec3f(id) + 0.5);
    let s = u.step.z * 3.7;
    var d = 10.0;
    for (var i = 0; i < 7; i++) {
        let h = three(vec3f(f32(i) * 7.13, s + 1.0, 4.2));
        let r = mix(0.05, 0.10, h.z);
        d = min(d, length(p - vec3f((h.x - 0.5) * 0.22, 0.10 + 0.12 * h.y, (hash3(h * 91.0) - 0.5) * 0.22)) - r);
    }
    d += (noise3(p * 16.0 + s) - 0.5) * 0.08 + (noise3(p * 37.0 + s) - 0.5) * 0.05;
    let fuel = smoothstep(0.03, -0.03, d);
    let pocket = smoothstep(0.44, 0.66, 0.5 * noise3(p * 24.0 + s + 9.0) + 0.5 * noise3(p * 61.0 + s));
    textureStore(out4, id, vec4f(fuel * 0.4, fuel * 1.2, fuel, fuel * pocket));
}

@compute @workgroup_size(4, 4, 4)
fn cs_carry_speed(@builtin(global_invocation_id) id: vec3u) {
    if (outside(id)) { return; }
    let p = vec3f(id) + 0.5; let n = cells();
    let a = before(p - vec3f(0.5, 0.0, 0.0)); let b = before(p - vec3f(0.0, 0.5, 0.0)); let c = before(p - vec3f(0.0, 0.0, 0.5));
    let v = vec3f(
        textureSampleLevel(speed, smooth_, (a + vec3f(0.5, 0.0, 0.0)) / n, 0.0).x,
        textureSampleLevel(speed, smooth_, (b + vec3f(0.0, 0.5, 0.0)) / n, 0.0).y,
        textureSampleLevel(speed, smooth_, (c + vec3f(0.0, 0.0, 0.5)) / n, 0.0).z);
    textureStore(out4, id, vec4f(v, 0.0));
}
@compute @workgroup_size(4, 4, 4)
fn cs_carry_gas(@builtin(global_invocation_id) id: vec3u) {
    if (outside(id)) { return; }
    let from_ = before(vec3f(id) + 0.5);
    textureStore(out4, id, textureSampleLevel(gas, smooth_, from_ / cells(), 0.0));
}
// Carries the gas back again to see what the first carry smeared, and mends half of that. Then the
// fuel burns, the hot gas cools and turns to smoke.
@compute @workgroup_size(4, 4, 4)
fn cs_mend_gas(@builtin(global_invocation_id) id: vec3u) {
    if (outside(id)) { return; }
    let n = cells(); let p = vec3f(id) + 0.5; let dt = u.step.x;
    let from_ = before(p);
    let hat = textureLoad(other, id, 0);
    let again = textureSampleLevel(other, smooth_, (p + (p - from_)) / n, 0.0);
    var g = hat + 0.5 * (textureLoad(gas, id, 0) - again);
    var low = vec4f(1e9); var high = vec4f(-1e9);
    let corner = vec3i(floor(from_ - 0.5));
    for (var i = 0; i < 8; i++) {
        let c = clamp(corner + vec3i(i & 1, (i >> 1u) & 1, (i >> 2u) & 1), vec3i(0), vec3i(i32(n) - 1));
        let v = textureLoad(gas, c, 0);
        low = min(low, v); high = max(high, v);
    }
    g = clamp(g, low, high);
    let burnt = g.z * (1.0 - exp(-BURN * dt));
    g.z -= burnt;
    let slow = g.w * (1.0 - exp(-1.7 * dt));
    g.w -= slow;
    let pocket = clamp(g.w * exp(1.7 * u.step.y), 0.0, 1.0);
    g.y += burnt * mix(0.55, 2.3, pocket) + slow * 5.2;
    g.x += burnt * 1.5 + slow * 0.5;
    // bright gas gives its heat away fastest
    let x = max(g.y, 0.0);
    g.y = max(x - dt * (3.4 * x + 1.6 * x * x * x), 0.0);
    // what thins out cools with it
    g.y *= 1.0 - dt * 1.6 * (1.0 - smoothstep(0.1, 0.7, g.x));
    g.x *= exp(-dt * (0.30 + 1.5 * smoothstep(0.5, 2.4, u.step.y)));
    // nothing reaches the sides of the box
    let at = p / n;
    let side = max(max(abs(at.x - 0.5), abs(at.z - 0.5)) * 2.0, at.y);
    g *= 1.0 - smoothstep(0.86, 0.99, side) * min(dt * 14.0, 1.0);
    textureStore(out4, id, max(g, vec4f(0.0)));
}

// How the gas turns, and how much.
@compute @workgroup_size(4, 4, 4)
fn cs_turn(@builtin(global_invocation_id) id: vec3u) {
    if (outside(id)) { return; }
    let p = vec3f(id) + 0.5; let e = vec2f(1.0, 0.0);
    let x = flow(p + e.xyy) - flow(p - e.xyy);
    let y = flow(p + e.yxy) - flow(p - e.yxy);
    let z = flow(p + e.yyx) - flow(p - e.yyx);
    let w = 0.5 * vec3f(y.z - z.y, z.x - x.z, x.y - y.x);
    textureStore(out4, id, vec4f(w, length(w)));
}
fn spin(p: vec3f) -> vec4f { return textureSampleLevel(other, smooth_, p / cells(), 0.0); }
fn push(p: vec3f) -> vec3f {
    let e = vec2f(1.0, 0.0);
    let g = textureSampleLevel(gas, smooth_, p / cells(), 0.0);
    // small swirls that the cells lose come back
    let up = vec3f(spin(p + e.xyy).w - spin(p - e.xyy).w, spin(p + e.yxy).w - spin(p - e.yxy).w, spin(p + e.yyx).w - spin(p - e.yyx).w);
    let w = spin(p);
    var f = 26.0 * cross(up / max(length(up), 1e-3), w.xyz) * smoothstep(0.02, 0.2, g.x + g.y);
    // hot gas rises, cold smoke hangs
    f.y += 2.9 * g.y + 0.10 * min(g.x, 1.0);
    // the air around is never still
    let q = place(p) * 3.2 + vec3f(0.0, -u.step.y * 0.8, u.step.z);
    f += (vec3f(noise3(q), noise3(q + 17.0), noise3(q + 31.0)) - 0.5) * 3.4 * smoothstep(0.02, 0.3, g.x);
    // the burst tears itself apart
    let k = place(p) / (0.12 + 1.6 * u.step.y) * 1.6 + u.step.z * 3.0;
    let tear = vec3f(noise3(k), noise3(k + 13.0), noise3(k + 29.0)) - 0.5 + 0.6 * (vec3f(noise3(k * 2.3), noise3(k * 2.3 + 13.0), noise3(k * 2.3 + 29.0)) - 0.5);
    f += tear * 330.0 * exp(-u.step.y * 9.0) * smoothstep(0.02, 0.3, g.x);
    return f;
}
@compute @workgroup_size(4, 4, 4)
fn cs_push(@builtin(global_invocation_id) id: vec3u) {
    if (outside(id)) { return; }
    let p = vec3f(id) + 0.5; let dt = u.step.x;
    var v = textureLoad(speed, id, 0).xyz;
    v += dt * vec3f(push(p - vec3f(0.5, 0.0, 0.0)).x, push(p - vec3f(0.0, 0.5, 0.0)).y, push(p - vec3f(0.0, 0.0, 0.5)).z);
    // the air it runs into holds it back
    v *= exp(-dt * (0.5 + 0.55 * length(v)));
    if (id.y == 0u) { v.y = 0.0; }
    textureStore(out4, id, vec4f(v, 0.0));
}

// How much more leaves a cell than it should: burning fuel must swell.
@compute @workgroup_size(4, 4, 4)
fn cs_spread(@builtin(global_invocation_id) id: vec3u) {
    if (outside(id)) { return; }
    let i = vec3i(id); let n = i32(cells());
    let here = textureLoad(speed, i, 0).xyz;
    let x = textureLoad(speed, min(i + vec3i(1, 0, 0), vec3i(n - 1)), 0).x;
    let y = textureLoad(speed, min(i + vec3i(0, 1, 0), vec3i(n - 1)), 0).y;
    let z = textureLoad(speed, min(i + vec3i(0, 0, 1), vec3i(n - 1)), 0).z;
    let q = place(vec3f(id) + 0.5);
    let k = q / (0.12 + 1.6 * u.step.y);
    let lumps = 0.1 + 2.6 * pow(0.6 * noise3(k * 2.2 + u.step.z * 5.0) + 0.4 * noise3(k * 5.1 + 7.0), 1.6);
    let swell = 6.3 * BURN * textureLoad(gas, i, 0).z * lumps * SPAN / cells();
    textureStore(out1, id, vec4f(x - here.x + y - here.y + z - here.z - swell, 0.0, 0.0, 0.0));
}
// The same on a grid of half as many cells.
@compute @workgroup_size(4, 4, 4)
fn cs_half(@builtin(global_invocation_id) id: vec3u) {
    if (any(id >= textureDimensions(out1))) { return; }
    var sum = 0.0;
    for (var i = 0u; i < 8u; i++) { sum += textureLoad(from1, id * 2u + vec3u(i & 1u, (i >> 1u) & 1u, i >> 2u), 0).x; }
    // eight cells' worth over a face of four
    textureStore(out1, id, vec4f(sum * 0.5, 0.0, 0.0, 0.0));
}
@compute @workgroup_size(4, 4, 4)
fn cs_guess(@builtin(global_invocation_id) id: vec3u) {
    if (any(id >= textureDimensions(out1))) { return; }
    let small = vec3i(textureDimensions(from1));
    let p = (vec3f(id) + 0.5) * 0.5 - 0.5; let i = vec3i(floor(p)); let f = p - floor(p);
    var sum = 0.0;
    for (var k = 0; k < 8; k++) {
        let o = vec3i(k & 1, (k >> 1u) & 1, (k >> 2u) & 1);
        let w = mix(1.0 - f, f, vec3f(o));
        sum += w.x * w.y * w.z * textureLoad(from1, clamp(i + o, vec3i(0), small - 1), 0).x;
    }
    textureStore(out1, id, vec4f(sum, 0.0, 0.0, 0.0));
}
// The ground pushes back; the other sides are open.
fn pressure(i: vec3i) -> f32 {
    let n = vec3i(textureDimensions(from1));
    let c = vec3i(i.x, max(i.y, 0), i.z);
    if (any(c < vec3i(0)) || any(c >= n)) { return 0.0; }
    return textureLoad(from1, c, 0).x;
}
@compute @workgroup_size(4, 4, 4)
fn cs_press(@builtin(global_invocation_id) id: vec3u) {
    if (any(id >= textureDimensions(out1))) { return; }
    let i = vec3i(id); let e = vec2i(1, 0);
    let sum = pressure(i + e.xyy) + pressure(i - e.xyy) + pressure(i + e.yxy) + pressure(i - e.yxy) + pressure(i + e.yyx) + pressure(i - e.yyx);
    let next = (sum - textureLoad(right1, i, 0).x) / 6.0;
    textureStore(out1, id, vec4f(mix(pressure(i), next, 0.92), 0.0, 0.0, 0.0));
}
@compute @workgroup_size(4, 4, 4)
fn cs_settle(@builtin(global_invocation_id) id: vec3u) {
    if (outside(id)) { return; }
    let i = vec3i(id); let e = vec2i(1, 0); let p = pressure(i);
    var v = textureLoad(speed, i, 0).xyz - (p - vec3f(pressure(i - e.xyy), pressure(i - e.yxy), pressure(i - e.yyx)));
    if (id.y == 0u) { v.y = 0.0; }
    textureStore(out4, id, vec4f(clamp(v, vec3f(-30.0), vec3f(30.0)), 0.0));
}

// What lights each part, on a grid of half as many cells. x: the sky's main light, y: the light
// from all around, z: how much shines from the fire itself, w: how thick it is there
@compute @workgroup_size(4, 4, 4)
fn cs_light(@builtin(global_invocation_id) id: vec3u) {
    let n = vec3f(textureDimensions(out4));
    if (any(vec3f(id) >= n)) { return; }
    let p = (vec3f(id) + 0.5) / n;
    let here = textureSampleLevel(gas, smooth_, p, 0.0);
    let sun = normalize(u.sun.xyz);
    var a = 0.0; var b = 0.0; let len = 0.025;
    for (var k = 1; k <= 22; k++) { a += textureSampleLevel(gas, smooth_, p + sun * len * f32(k), 0.0).x * step(0.0, 1.0 - max(p.x + sun.x * len * f32(k), p.y + sun.y * len * f32(k))); }
    for (var k = 1; k <= 8; k++) {
        let far = 0.03 * f32(k);
        b += textureSampleLevel(gas, smooth_, p + vec3f(0.0, far, 0.0), 0.0).x
           + 0.5 * textureSampleLevel(gas, smooth_, p + vec3f(far, far * 0.4, 0.0), 0.0).x + 0.5 * textureSampleLevel(gas, smooth_, p + vec3f(-far, far * 0.4, 0.0), 0.0).x
           + 0.5 * textureSampleLevel(gas, smooth_, p + vec3f(0.0, far * 0.4, far), 0.0).x + 0.5 * textureSampleLevel(gas, smooth_, p + vec3f(0.0, far * 0.4, -far), 0.0).x;
    }
    let h = max(here.y - 0.15, 0.0);
    textureStore(out4, id, vec4f(exp(-a * len * SPAN * 17.0), exp(-b * 0.03 * SPAN * 1.8), h * h * 2.0, here.x));
}
// The fire's light spreads through the smoke, a cell farther with every round.
@compute @workgroup_size(4, 4, 4)
fn cs_shine(@builtin(global_invocation_id) id: vec3u) {
    let n = vec3i(textureDimensions(out4)); let i = vec3i(id);
    if (any(i >= n)) { return; }
    let here = textureLoad(other, i, 0); let e = vec2i(1, 0);
    var sum = 0.0;
    sum += textureLoad(other, min(i + e.xyy, n - 1), 0).z + textureLoad(other, max(i - e.xyy, vec3i(0)), 0).z;
    sum += textureLoad(other, min(i + e.yxy, n - 1), 0).z + textureLoad(other, max(i - e.yxy, vec3i(0)), 0).z;
    sum += textureLoad(other, min(i + e.yyx, n - 1), 0).z + textureLoad(other, max(i - e.yyx, vec3i(0)), 0).z;
    let kept = 1.0 / (1.0 + 0.10 * here.w);
    textureStore(out4, id, vec4f(here.xy, max(here.z * 0.55, 0.0) + sum / 6.0 * 0.45 * kept, here.w));
}
