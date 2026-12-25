// Fire, smoke and explosions: gas with real depth, drawn by walking through it from the eye.
// Places are counted from the foot of the layer in its heights: x right, y up, z to the viewer.
// The same second always gives the same picture. An explosion's gas comes from `gas_passes.wgsl`.

struct EffectUniforms {
    // x = 100 explosion, 101 fire, 102 smoke; y = mix, z = seconds since it began, w = progress
    header: vec4f,
    // width, height, seed, 1 in linear light
    fx_meta: vec4f,
    p0: vec4f, p1: vec4f, p2: vec4f,
    // how wide it is for its height, 1 when it can be seen, how far between two steps of the gas
    p3: vec4f,
    // the fire's color, the smoke's color
    c0: vec4f, c1: vec4f,
    // the way to the light of the place
    c2: vec4f,
    // xyz: what a pixel right, a pixel down and 1 add to the way it looks. w: the eye
    way_x: vec4f, way_y: vec4f, way_1: vec4f,
}
@group(0) @binding(0) var<uniform> u: EffectUniforms;
@group(0) @binding(1) var src: texture_2d<f32>;
// what is already drawn under the layer
@group(0) @binding(2) var behind: texture_2d<f32>;
@group(0) @binding(4) var samp: sampler;
@group(0) @binding(5) var gas_now: texture_3d<f32>;
@group(0) @binding(6) var gas_before: texture_3d<f32>;
@group(0) @binding(7) var gas_lit: texture_3d<f32>;
@group(0) @binding(8) var front: texture_2d<f32>; // what stands in front, on clear

struct Screen {
    @builtin(position) at: vec4f,
    @location(0) uv: vec2f,
    // the light of the place the gas is in
    @location(1) @interpolate(flat, either) day: vec3f,
    // xyz: the middle of the fire, w: how much it shines
    @location(2) @interpolate(flat, either) heart: vec4f,
}
@vertex
fn vs_burn(@builtin(vertex_index) v: u32) -> Screen {
    let uv = vec2f(f32((v << 1u) & 2u), f32(v & 2u));
    return Screen(vec4f(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0), uv, daylight(), hearth());
}

fn linear(c: vec3f) -> vec3f {
    return select(pow((c + 0.055) / 1.055, vec3f(2.4)), c / 12.92, c <= vec3f(0.04045));
}
fn shown_light(c: vec3f) -> vec3f {
    let v = clamp(c, vec3f(0.0), vec3f(1.0));
    return select(1.055 * pow(v, vec3f(1.0 / 2.4)) - 0.055, v * 12.92, v <= vec3f(0.0031308));
}
fn hash2(p: vec2f) -> f32 {
    var q = fract(p.xyx * 0.1031);
    q += dot(q, q.yzx + 33.33);
    return fract((q.x + q.y) * q.z);
}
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
    let i = floor(p);
    let f = fract(p);
    let s = f * f * (3.0 - 2.0 * f);
    let e = vec2f(0.0, 1.0);
    return mix(
        mix(mix(hash3(i), hash3(i + e.yxx), s.x), mix(hash3(i + e.xyx), hash3(i + e.yyx), s.x), s.y),
        mix(mix(hash3(i + e.xxy), hash3(i + e.yxy), s.x), mix(hash3(i + e.xyy), hash3(i + e.yyy), s.x), s.y),
        s.z);
}
// The glow at a heat of 0 to 1.6: the fire's color, deep where it is cool and pale where it is hot.
fn hot(heat: f32) -> vec3f {
    let x = clamp(heat, 0.0, 1.6);
    let c = max(u.c0.rgb, vec3f(0.004));
    return pow(c, vec3f(mix(2.6, 0.62, x / 1.6))) * (0.10 + 3.3 * x * x);
}
// round lumps with sharp creases between them, as smoke rolls
fn puffs(p: vec3f, octaves: i32) -> f32 {
    var at = p; var sum = 0.0; var amp = 0.5; var all = 0.0;
    for (var i = 0; i < octaves; i++) {
        sum += amp * abs(noise3(at) * 2.0 - 1.0); all += amp;
        at = vec3f(at.y * 0.8 + at.z * 0.6, at.x * 0.9 - at.y * 0.3, at.z * 0.8 - at.x * 0.5) * 2.03 + 7.3; amp *= 0.52;
    }
    return sum / all;
}

// How much the gas is worn away near the sides and top of its box, so it ends in puffs, not a cut.
// side and top: how far out this point is, 1 at the edge
var<private> worn: f32;
fn wear(side: f32, top: f32) {
    let out = length(max(vec2f(abs(side), top) - 0.55, vec2f(0.0)));
    worn = 0.95 * pow(smoothstep(0.05, 0.45, out), 1.4);
}

// How bright white paper would be in this picture, and of what color: the smoke is lit like that.
fn daylight() -> vec3f {
    var sum = vec3f(0.0); var all = 0.0;
    for (var i = 0; i < 192; i++) {
        let c = textureSampleLevel(behind, samp, (vec2f(f32(i % 16), f32(i / 16)) + 0.5) / vec2f(16.0, 12.0), 0.0);
        let v = select(linear(c.rgb), c.rgb, u.fx_meta.w > 0.5);
        sum += v * v * c.a; all += c.a;
    }
    if (all < 20.0) { return vec3f(0.75); }
    return clamp(1.5 * sqrt(sum / all), vec3f(0.03), vec3f(1.6));
}

const LIFE: f32 = 4.0;
fn explodes() -> bool { return u.header.x < 100.5; }
// How much of a fire burns: it catches in p1.z seconds and dies in the last p1.w.
fn into() -> f32 {
    return clamp(u.header.z / max(u.p1.z, 0.001), 0.0, 1.0) * clamp((u.p2.x - u.header.z) / max(u.p1.w, 0.001), 0.0, 1.0);
}
fn hearth() -> vec4f {
    if (!explodes()) {
        return vec4f(0.0, 0.3 * u.p1.y, 0.0, 0.5 * into() * (0.8 + 0.4 * noise3(vec3f(u.header.z * 6.0, u.fx_meta.z, 2.0))));
    }
    var sum = vec4f(0.0);
    for (var i = 0; i < 1728; i++) {
        let p = (vec3f(f32(i % 12), f32(i / 12 % 12), f32(i / 144)) + 0.5) / 12.0;
        let shine = pow(max(textureSampleLevel(gas_now, samp, p, 0.0).y - 0.10, 0.0), 1.6);
        sum += vec4f((p - vec3f(0.5, 0.0, 0.5)) * shine, shine);
    }
    let since = u.header.w * LIFE;
    let power = min(2.6 * sqrt(sum.w / 1728.0 * 18.0), 2.0) + 1.6 * exp(-since * 14.0);
    return vec4f(select(vec3f(0.0, 0.08, 0.0), sum.xyz / max(sum.w, 1e-4), sum.w > 0.05), power);
}

// Bits thrown out, each a short bright line that slows, falls and dims.
fn debris(eye: vec3f, way: vec3f, middle: vec3f, through: ptr<function, f32>) -> vec3f {
    let now = u.header.w * LIFE; var light = vec3f(0.0);
    let far = dot(middle - eye, way);
    for (var i = 0; i < 110; i++) {
        let h = three(vec3f(f32(i), u.fx_meta.z + 0.5, 9.1));
        let k = three(vec3f(f32(i) + 0.5, 3.7, u.fx_meta.z));
        if (h.z > u.p0.z) { continue; }
        let left = 1.0 - now / (LIFE * mix(0.12, 0.42, k.z));
        if (left <= 0.0) { continue; }
        let turnr = 6.2831 * h.x; let lift = mix(0.1, 1.35, k.x);
        let speed = mix(0.7, 2.6, h.y * h.y + 0.1 * k.z);
        let go = vec3f(cos(turnr) * cos(lift), sin(lift), sin(turnr) * cos(lift)) * speed;
        let t0 = max(now - 0.03, 0.0);
        var a = go * (1.0 - exp(-now * 1.7)) / 1.7 - vec3f(0.0, 0.8 * now * now - 0.05, 0.0);
        var b = go * (1.0 - exp(-t0 * 1.7)) / 1.7 - vec3f(0.0, 0.8 * t0 * t0 - 0.05, 0.0);
        a.y = max(a.y, 0.004); b.y = max(b.y, 0.004);
        a -= eye; b -= eye;
        // across the sight line only
        let deep = dot(a, way);
        if (deep > reach) { continue; }
        a -= way * deep; b -= way * dot(b, way);
        let q = b - a;
        let near = length(a + q * clamp(dot(-a, q) / max(dot(q, q), 1e-8), 0.0, 1.0));
        let w = mix(0.0012, 0.0042, k.y * k.y) * (0.4 + 0.6 * left);
        if (near > w * 14.0) { continue; }
        let bit = (1.0 - smoothstep(w * 0.4, w * 1.5, near)) + 0.16 * exp(-near / (w * 3.0));
        light += hot(0.6 + 1.0 * left) * bit * u.p0.x * select(1.0, *through, deep > far);
    }
    return light;
}
fn explosion(eye: vec3f, way: vec3f, at: vec2f, day: vec3f, heart: vec4f) -> vec4f {
    let since = u.header.w * LIFE; let strength = u.p0.x;
    let grain = hash2(floor(at) + fract(since * 7.0) * 61.0);
    let look = GasLook(linear(u.c0.rgb), linear(u.c1.rgb) * 1.8 * day, strength, since, mix(0.35, 1.28, u.p0.y), u.p3.z, grain, u.fx_meta.z * 0.137 % 50.0);
    let r = gas_seen(eye * GAS_SPAN, way, look);
    var through = r.a;
    var light = r.rgb + debris(eye, way, heart.xyz, &through);
    // the flash: white at first, and thinner outward with no edge
    let v = heart.xyz - eye;
    let away = length(v - way * dot(v, way)) * 2.2;
    let flash = exp(-since * 8.0) * 3.0 + exp(-since * 3.5) * 0.08;
    let first = mix(linear(u.c0.rgb), vec3f(1.0, 0.86, 0.62), 0.85 * clamp(flash / 3.0, 0.0, 1.0));
    // what stands in front of it hides it, but in the first moments the lens is flooded
    let veil = mix(1.0, 0.30, smoothstep(0.24, 0.50, since));
    let air = first * flash * exp(-away * 5.0) * strength * (1.0 - smoothstep(0.3, 0.98, away));
    light += air * mix(0.3, 1.0, through) * mix(veil, 1.0, smoothstep(-0.25, 0.05, reach - dot(v, way)));
    let haze = (1.0 - exp(-1.3 * max(air.r, max(air.g, air.b)))) * mix(veil, 1.0, smoothstep(-0.25, 0.05, reach - dot(v, way)));
    let alpha = 1.0 - through * (1.0 - haze);
    let shown = min((1.0 - exp(-light * 1.15)) * 1.05, vec3f(1.0)); // a camera burns out to white
    let cover = clamp(max(alpha, max(shown.r, max(shown.g, shown.b))), 0.0, 1.0);
    return vec4f(shown_light(shown / max(cover, 0.001)), cover);
}
// Where a sight line goes through a box: x from, y to.
fn through_box(eye: vec3f, way: vec3f, low: vec3f, high: vec3f) -> vec2f {
    let inv = 1.0 / select(way, vec3f(1e-6), abs(way) < vec3f(1e-6));
    let a = (low - eye) * inv; let b = (high - eye) * inv;
    return vec2f(max(max(max(min(a.x, b.x), min(a.y, b.y)), min(a.z, b.z)), 0.0), min(min(min(max(a.x, b.x), max(a.y, b.y)), max(a.z, b.z)), reach));
}
// How much is left near the sides and top of its room, so that nothing ends in a straight cut.
fn inside(p: vec3f, wide: f32, high: f32) -> f32 {
    return clamp((1.0 - 2.0 * max(abs(p.x), abs(p.z)) / wide) * 7.0, 0.0, 1.0) * clamp((1.0 - p.y / high) * 10.0, 0.0, 1.0);
}

fn fine(p: vec3f, octaves: i32) -> f32 {
    var at = p; var sum = 0.0; var amp = 0.5;
    for (var i = 0; i < octaves; i++) {
        sum += amp * noise3(at);
        at = vec3f(at.x * 0.8 + at.z * 0.6, at.y, at.z * 0.8 - at.x * 0.6) * 2.05 + 5.1; amp *= 0.5;
    }
    return sum;
}
// p: x and z from the middle, y up from the ground, 0..1 of the height. x: soot, y: fire
fn flame(p: vec3f, wide: f32, wind: f32, into: f32) -> vec3f {
    let t = u.header.z * u.p0.z;
    let h = max(p.y, 0.0);
    var q = vec3f(p.x - wind * h * h * 0.8, p.y, p.z);
    let up = smoothstep(-0.05, 0.55, h);
    // it leans and curls as it rises, big rolls first, then small ones
    let a = vec3f(q.x * 2.4, q.y * 2.0 - t * 1.9, q.z * 2.4) + u.fx_meta.z * 3.0;
    q += (vec3f(noise3(a), 0.5, noise3(a + 23.0)) - 0.5) * vec3f(0.62, 0.0, 0.62) * up;
    let b = vec3f(q.x * 6.5, q.y * 4.6 - t * 3.6, q.z * 6.5) + u.fx_meta.z;
    q += (vec3f(noise3(b), noise3(b + 11.0), noise3(b + 37.0)) - 0.5) * vec3f(0.20, 0.16, 0.20) * (0.25 + up);
    let at = vec3f(q.x * 7.5, q.y * 2.6 - t * 4.0, q.z * 7.5) + u.fx_meta.z;
    let n = fine(at, 4);
    // separate tongues, each with its own height that jumps up and tears off
    let place = q.xz / max(wide, 0.05);
    let tall = 0.22 + 1.25 * pow(noise3(vec3f(place * 5.0, t * 1.5 + u.fx_meta.z)), 1.4) * (1.0 - 0.70 * smoothstep(0.0, 0.55, length(place)));
    let base = wide * 0.44 * (0.72 + 0.28 * smoothstep(0.0, 0.14, h)) * (1.0 - 0.45 * h);
    let away = length(q.xz) / max(base, 0.001);
    let fuel = 1.0 - away * away - 1.25 * h / tall + (n - 0.50) * (3.4 + 2.2 * up) - (1.0 - into) * 1.5;
    let floor_ = smoothstep(0.0, 0.10, p.y + (n - 0.5) * 0.14 - 0.05 * away * away + 0.05);
    let sheet = exp(-pow((fuel - 0.16) / 0.20, 2.0)) + 0.10 * smoothstep(0.1, 0.6, fuel);
    return vec3f(smoothstep(-0.45, 0.2, fuel) * up * floor_, sheet * floor_ * (0.45 + 0.75 * smoothstep(0.30, 0.62, n)), fuel);
}
fn fire(eye: vec3f, way: vec3f, at: vec2f, into: f32) -> vec4f {
    let strength = u.p0.x; let smoke = u.p0.y; let wind = u.p0.w; let wide = u.p1.x; let height = u.p1.y;
    var light = vec3f(0.0); var through = 1.0;
    let far = max(wide * 0.55, 0.02); let side = u.p3.x * 0.5;
    let go = through_box(eye, way, vec3f(-side, -0.03, -far), vec3f(side, 1.0, far));
    if (go.y <= go.x) { return vec4f(0.0); }
    let len = 2.0 * far / 72.0;
    var t = go.x + len * hash2(floor(at) + fract(u.header.z * 7.0) * 61.0);
    for (var i = 0; i < 160; i++) {
        if (t > go.y || through < 0.01) { break; }
        let p = eye + way * t; t += len;
        let q = vec3f(p.x, p.y / height, p.z) * 1.05;
        let c = flame(q, wide, wind, into) * inside(vec3f(p.x, p.y, 0.0), u.p3.x, 1.0);
        if (c.y <= 0.003 && c.x <= 0.003) { continue; }
        let h = clamp(q.y, 0.0, 1.2);
        let heat = 1.02 - 0.62 * h + 0.45 * clamp(c.z, -0.4, 0.6);
        light += through * hot(heat) * c.y * len / wide * 3.6 * strength;
        through *= exp(-(c.y * 1.6 + c.x * 2.2 * smoke) * len / wide);
    }
    let shown = 1.0 - exp(-light * 1.1);
    let alpha = clamp(max(max(shown.r, shown.g), max(shown.b, 1.0 - through)), 0.0, 1.0);
    return vec4f(shown / max(alpha, 0.001), alpha);
}

// y up from the source, 0..1 of the height
fn column(p: vec3f, octaves: i32, wide: f32, wind: f32, into: f32) -> f32 {
    let t = u.header.z * u.p0.z * 0.22;
    let h = max(p.y, 0.0);
    var q = vec3f(p.x - wind * h * sqrt(h) * 0.7, p.y, p.z);
    let a = vec3f(q.x * 1.6, q.y * 2.4 - t * 2.0, q.z * 1.6) + u.fx_meta.z * 3.0;
    q += (vec3f(noise3(a), 0.5, noise3(a + 23.0)) - 0.5) * vec3f(0.42, 0.0, 0.42) * smoothstep(0.02, 0.7, h);
    let r = wide * (0.15 + 0.38 * pow(h, 0.75));
    let d = length(q.xz) - r;
    if (d > 0.22) { return 0.0; }
    let fine = 3.6 / (0.55 + 0.75 * h);
    let n = puffs(vec3f(q.x, q.y - t, q.z) * fine + u.fx_meta.z * 1.7, octaves);
    let deep = -d + (n - 0.27) * (0.10 + 0.50 * h) * (0.5 + wide) - worn;
    let rise = smoothstep(0.0, 0.25, into * 1.3 - h);
    return smoothstep(0.0, 0.03 + 0.22 * h, deep) * smoothstep(-0.01, 0.05, p.y) * (1.0 - smoothstep(0.55, 1.02, h + (0.3 - n) * 0.5)) * rise;
}
fn smoke_column(eye: vec3f, way: vec3f, at: vec2f, into: f32, day: vec3f) -> vec4f {
    let thick = u.p0.y; let wind = u.p0.w; let wide = u.p1.x;
    var light = vec3f(0.0); var through = 1.0;
    let far = wide * 0.75 + 0.2; let side = u.p3.x * 0.5;
    let go = through_box(eye, way, vec3f(-side, 0.0, -far), vec3f(side, 1.0, far));
    if (go.y <= go.x) { return vec4f(0.0); }
    let len = 2.0 * far / 64.0;
    let sun = normalize(u.c2.xyz);
    var t = go.x + len * hash2(floor(at) + fract(u.header.z * 7.0) * 61.0);
    for (var i = 0; i < 150; i++) {
        if (t > go.y || through < 0.01) { break; }
        let p = eye + way * t; t += len;
        wear(p.x / side, p.y + 0.06);
        let q = p * 1.04;
        let c = column(q, 5, wide, wind, into);
        if (c <= 0.004) { continue; }
        var shade = 0.0;
        for (var k = 1; k <= 4; k++) { shade += column(q + sun * 0.02 * f32(k * k), 3, wide, wind, into); }
        let lit = (0.22 + 1.5 * exp(-shade * 0.9)) * inside(vec3f(p.x, p.y, 0.0), u.p3.x, 1.0);
        let a = 1.0 - exp(-c * len * mix(5.0, 32.0, thick));
        light += through * a * lit * linear(u.c1.rgb) * day;
        through *= 1.0 - a;
    }
    let alpha = 1.0 - through;
    return vec4f(shown_light((1.0 - exp(-light * 1.3)) / max(alpha, 0.001)), alpha);
}

// What it does to the place around it: the smoke's shadow on the ground, and the fire's light, in
// that place's own colors, warmer and brighter near the fire.
fn fills(at: vec2f) -> bool {
    return all(at >= vec2f(0.0)) && all(at <= u.fx_meta.xy) && textureSampleLevel(front, samp, at / u.fx_meta.xy, 0.0).a >= 0.5;
}
// How far the thing in front is that covers this pixel. It stands on the ground where its shape
// ends below, and goes straight up from there, facing the eye.
fn stands(px: vec2f, eye: vec3f, way: vec3f) -> f32 {
    let a = u.way_x.xyz; let b = u.way_y.xyz; let c = u.way_1.xyz;
    let down = vec3f(0.0, -1.0, 0.0);
    let turned = sign(dot(cross(a, b), c));
    let to_ = vec3f(dot(cross(b, c), down), dot(cross(c, a), down), dot(cross(a, b), down)) * turned;
    let step_ = normalize(to_.xy - px * to_.z) * u.fx_meta.y / 160.0;
    let side = vec2f(step_.y, -step_.x);
    var end = px; var past = step_;
    // down in long steps, then in shorter ones, so that all of one thing finds the same foot
    for (var pass_ = 0; pass_ < 3; pass_++) {
        for (var i = 0; i < 150; i++) {
            let next = end + past;
            if (fills(next)) { end = next; continue; }
            // a wall that bulges or leans hangs over its foot: go on under it
            var found = false;
            for (var k = 1; k < 13 && !found; k++) {
                for (var way_ = -1.0; way_ < 2.0; way_ += 2.0) {
                    let beside = end + side * f32(k) * way_;
                    if (!found && fills(beside) && fills(beside + past)) { end = beside + past; found = true; }
                }
            }
            if (!found) { break; }
        }
        past *= 0.3;
    }
    // to a small part of a pixel, or the fire is cut in steps
    for (var i = 0; i < 7; i++) {
        past *= 0.5;
        if (fills(end + past)) { end += past; }
    }
    // a thing in the air is as far away as the place it stood on
    end.y = max(end.y, u.c2.w * u.fx_meta.y);
    let ray = normalize(a * end.x + b * end.y + c);
    if (ray.y > -1e-3) { return 1e6; }
    let ground = eye - ray * eye.y / ray.y;
    let face = normalize(vec3f(eye.x - ground.x, 0.0, eye.z - ground.z) + vec3f(0.0, 0.0, 1e-5));
    let across = dot(way, face);
    if (across > -1e-3) { return length(ground - eye); }
    return max(dot(ground - eye, face) / across, 0.0);
}
// `thing` is how much of the pixel something in front covers, `held` how far away that is.
fn around(uv: vec2f, eye: vec3f, way: vec3f, heart: vec4f, day: vec3f, thing: f32, held: f32) -> vec4f {
    let seen = textureSampleLevel(behind, samp, uv, 0.0);
    let much = u.p2.y * clamp(u.header.y, 0.0, 1.0);
    if (seen.a <= 0.001) { return vec4f(0.0); }
    // Nothing tells how far each thing is. It is on the ground, or not much farther than the fire.
    let v = heart.xyz - eye; let nearest = max(dot(v, way), 0.05);
    var t = nearest * 1.45;
    var shadow = 1.0;
    if (way.y < -1e-4) {
        let hit = -eye.y / way.y;
        if (explodes()) {
            let g = eye + way * hit;
            if (max(abs(g.x), abs(g.z)) < 1.6) { shadow = gas_shadow(g * GAS_SPAN, normalize(u.c2.xyz), mix(0.35, 1.28, u.p0.y)); }
        }
        t = min(t, hit);
    }
    t = mix(t, min(held, 1e3), thing);
    let far = length(eye + way * t - heart.xyz) / select(0.55 * max(u.p1.x, 0.3) * 1.6, 0.8, explodes());
    // the darker the place, the more of its light is the fire's
    let dim = clamp(0.8 / max(dot(day, vec3f(0.2126, 0.7152, 0.0722)), 0.05), 1.0, 7.0);
    // the side of it that the eye sees is turned from a fire behind it
    let turned = mix(1.0, 1.0 - 0.88 * smoothstep(-0.1, 0.10, nearest - held), thing);
    let w = turned * 0.95 * pow(max(heart.w, 0.0), 0.7) * u.p0.x * much * dim / pow(1.0 + far * far, 1.5);
    let is_linear = u.fx_meta.w > 0.5;
    let before = select(linear(seen.rgb), seen.rgb, is_linear);
    // the eye closes a little for a bright fire, so white things take its color too
    let k = min(w, 1.0) * 0.12 * seen.a;
    let dark = mix(1.0, shadow, clamp(u.header.y, 0.0, 1.0) * seen.a);
    let tint = pow(linear(u.c0.rgb), vec3f(0.62)); // softer than the flame itself
    // and a haze around it, as a lens sees something this bright
    let off = length(v - way * dot(v, way)) / nearest * 3.0;
    let haze = tint * min(heart.w, 2.0) * u.p0.x * much * 0.035 / (1.0 + off * off * 4.0) * select(0.4, 1.0, explodes()) * mix(1.0, turned, thing);
    var lit = before * (1.0 - k) * dark + before * tint * w * 1.5 + haze * seen.a;
    lit /= 1.0 + max(lit - 0.8, vec3f(0.0)) * 0.8;
    let after = select(shown_light(lit), lit, is_linear);
    let cover = 1.0 - (1.0 - k) * select(shown_light(vec3f(dark)).x, dark, is_linear);
    return vec4f(max(after - seen.rgb * (1.0 - cover), vec3f(0.0)), cover);
}
fn burning(kind: i32, eye: vec3f, way: vec3f, px: vec2f, day: vec3f, heart: vec4f) -> vec4f {
    if (kind == 100) { return explosion(eye, way, px, day, heart); }
    if (kind == 101) { return fire(eye, way, px, into()); }
    return smoke_column(eye, way, px, into(), day);
}
@fragment
fn fs_burn(in: Screen) -> @location(0) vec4f {
    var under = textureSampleLevel(src, samp, in.uv, 0.0);
    if (u.p3.y < 0.5) { return under; }
    let px = in.uv * u.fx_meta.xy;
    let eye = vec3f(u.way_x.w, u.way_y.w, u.way_1.w);
    let way = normalize(u.way_x.xyz * px.x + u.way_y.xyz * px.y + u.way_1.xyz);
    let kind = i32(round(u.header.x));
    var thing = 0.0; var held = 1e6;
    if (u.p3.w > 0.5) {
        thing = smoothstep(0.15, 0.85, textureSampleLevel(front, samp, in.uv, 0.0).a);
        if (thing > 0.004) { held = stands(px, eye, way); }
    }
    if (kind != 102) { under += around(in.uv, eye, way, in.heart, in.day, thing, held) * (1.0 - under.a); }
    var made = vec4f(0.0);
    if (thing < 0.996) { made = burning(kind, eye, way, px, in.day, in.heart); }
    if (thing > 0.004) {
        // what burns behind it is hidden, what burns before it is not
        reach = held;
        let near = burning(kind, eye, way, px, in.day, in.heart);
        let a = mix(made.a, near.a, thing);
        made = vec4f(mix(made.rgb * made.a, near.rgb * near.a, thing) / max(a, 1e-4), a);
    }
    let a = made.a * clamp(u.header.y, 0.0, 1.0);
    var rgb = clamp(made.rgb, vec3f(0.0), vec3f(1.0));
    if (u.fx_meta.w > 0.5) { rgb = linear(rgb); }
    return vec4f(rgb * a + under.rgb * (1.0 - a), a + under.a * (1.0 - a));
}
