// Draws the gas that `gas_passes.wgsl` made, along one sight line.
const GAS_SPAN: f32 = 2.4;
struct GasLook { fire: vec3f, smoke: vec3f, strength: f32, since: f32, thick: f32, share: f32, jitter: f32, seed: f32 }
fn gas_noise(p: vec3f) -> vec3f {
    let i = floor(p); let f = fract(p); let s = f * f * (3.0 - 2.0 * f);
    var sum = vec3f(0.0);
    for (var k = 0; k < 8; k++) {
        let o = vec3f(f32(k & 1), f32((k >> 1u) & 1), f32((k >> 2u) & 1));
        var q = fract((i + o) * vec3f(0.1031, 0.1030, 0.0973)); q += dot(q, q.yxz + 33.33);
        let w = mix(1.0 - s, s, o);
        sum += w.x * w.y * w.z * fract((q.xxy + q.yxx) * q.zyx);
    }
    return sum - 0.5;
}
fn gas_glow(fire: vec3f, heat: f32) -> vec3f {
    // deep color where it cools, pale where it is hottest
    let x = clamp(heat, 0.0, 1.5);
    return pow(max(fire, vec3f(0.004)), vec3f(mix(1.45, 0.30, smoothstep(0.15, 0.80, x)))) * 190.0 * pow(x, 2.6);
}
// How far a sight line gets, in heights, before something stands in its way.
var<private> reach: f32 = 1e6;
// eye and way in units from the middle of the ground, y up. Gives light (not yet shown) and how
// much of what is behind comes through.
fn gas_seen(eye: vec3f, way: vec3f, look: GasLook) -> vec4f {
    let half_ = GAS_SPAN * 0.5;
    let low = vec3f(-half_, 0.0, -half_); let high = vec3f(half_, GAS_SPAN, half_);
    let inv = 1.0 / select(way, vec3f(1e-6), abs(way) < vec3f(1e-6));
    let a = (low - eye) * inv; let b = (high - eye) * inv;
    let from_ = max(max(max(min(a.x, b.x), min(a.y, b.y)), min(a.z, b.z)), 0.0);
    let to = min(min(min(max(a.x, b.x), max(a.y, b.y)), max(a.z, b.z)), reach * GAS_SPAN);
    var light = vec3f(0.0); var through = 1.0;
    if (to <= from_) { return vec4f(0.0, 0.0, 0.0, 1.0); }
    let young = 1.0 - smoothstep(0.10, 0.50, look.since);
    // its first jets have sharp sides: finer steps, or they are full of dots
    let len = GAS_SPAN / select(260.0, 340.0, young > 0.01);
    let fresh = 1.0 - smoothstep(0.14, 0.34, look.since);
    var t = from_ + len * look.jitter;
    for (var i = 0; i < 590; i++) {
        if (t > to || through < 0.01) { break; }
        let at = eye + way * t;
        t += len;
        // It bursts out in jets, not as a ball, and faster than the shutter: each is smeared along
        // its way. Both are gone once it rolls.
        var from_middle = at - vec3f(0.0, 0.10, 0.0);
        if (young > 0.01) {
            let far = length(from_middle);
            let to_ = from_middle / max(far, 1e-3);
            let jets = gas_noise(to_ * 1.7 + look.seed).x * 1.7 + gas_noise(to_ * 4.3 - look.seed).y * 1.0 + gas_noise(to_ * 13.0 + look.seed).z * 0.7;
            let smear = fract(look.jitter * 0.12 + f32(i) * 0.61803) * 0.26;
            from_middle /= max(1.0 + young * (jets * 0.95 + smear - 0.05) * (1.0 - smoothstep(0.65, 1.12, max(max(abs(at.x), abs(at.z)), at.y * 0.55))), 0.35);
        }
        var p = (from_middle + vec3f(0.0, 0.10, 0.0) - low) / GAS_SPAN;
        // the air near it glows, as a lens shows something far too bright
        light += through * gas_glow(look.fire, 0.42) * textureSampleLevel(gas_lit, samp, (at - low) / GAS_SPAN, 0.0).z * look.strength * len * 0.30;
        let near = textureSampleLevel(gas_now, samp, p, 0.0);
        if (near.x + near.y < 0.004) { continue; }
        // curls finer than the cells, that swell and rise with the gas
        let q = (at - vec3f(0.0, 0.35 * look.since, 0.0)) / (0.45 + 0.55 * min(look.since * 3.0, 1.0));
        p += (gas_noise(q * 9.0 + look.since * 0.7) * 0.024 + gas_noise(q * 21.0 - look.since) * 0.010) * smoothstep(0.0, 0.12, look.since) * mix(1.0, 0.5, smoothstep(0.5, 2.0, look.since));
        let g = mix(textureSampleLevel(gas_before, samp, p, 0.0), textureSampleLevel(gas_now, samp, p, 0.0), look.share);
        // the glow of a lump runs over into the folds beside it
        let o = vec3f(0.016, -0.016, 0.0);
        let s0 = textureSampleLevel(gas_now, samp, p + o.xxx, 0.0); let s1 = textureSampleLevel(gas_now, samp, p + o.xyy, 0.0);
        let s2 = textureSampleLevel(gas_now, samp, p + o.yxy, 0.0); let s3 = textureSampleLevel(gas_now, samp, p + o.yyx, 0.0);
        let round = 0.25 * (s0.y + s1.y + s2.y + s3.y);
        // which way the side of this lump looks: round lumps are bright where they face the eye, and
        // dark at their edges and in the folds between them
        let body = vec4f(s0.x + s0.y, s1.x + s1.y, s2.x + s2.y, s3.x + s3.y);
        let slope = o.xxx * body.x + o.xyy * body.y + o.yxy * body.z + o.yyx * body.w;
        let steep = length(slope);
        let facing = dot(slope, way) / max(steep, 1e-6);
        let lump = mix(1.0, smoothstep(-0.25, 0.95, facing), smoothstep(0.0006, 0.004, steep) * smoothstep(0.02, 0.20, look.since));
        let fold = clamp((g.x + g.y - 0.25 * (body.x + body.y + body.z + body.w)) * 5.0, -0.5, 0.5);
        var heat = mix(g.y, round, 0.7);
        // its rim is torn into tongues, that lean the way the gas rises
        let tear = gas_noise(vec3f(q.x * 8.0, q.y * 5.0, q.z * 8.0) + look.since * 1.6).x + 0.6 * gas_noise(q * vec3f(20.0, 12.0, 20.0) - look.since * 3.1).y;
        let rim = 1.0 - smoothstep(0.15, 0.70, round);
        heat = max(heat + tear * mix(0.75, 0.22, smoothstep(0.35, 1.0, look.since)) * rim * smoothstep(0.02, 0.10, look.since), 0.0) * smoothstep(0.0, 0.10, g.y);
        // curls much finer than the cells: cold soot folded into the fire
        let q1 = vec3f(0.36 * q.x + 0.48 * q.y - 0.80 * q.z, -0.80 * q.x + 0.60 * q.y, 0.48 * q.x + 0.64 * q.y + 0.60 * q.z);
        let q2 = vec3f(0.36 * q1.y + 0.48 * q1.z - 0.80 * q1.x, -0.80 * q1.y + 0.60 * q1.z, 0.48 * q1.y + 0.64 * q1.z + 0.60 * q1.x);
        // each size is turned another way, or the cells of the noise show as a grid
        let curl = gas_noise(q1 * 33.0 + g.xyz * 1.5 - look.since * 1.3).x + 0.75 * gas_noise(q2 * 71.0 + look.since * 2.1).y + 0.22 * gas_noise((q1 + q2) * 106.0 - look.since * 2.9).z;
        heat = max(heat + (curl * 0.34 - 0.05) * (1.0 - 0.75 * smoothstep(0.40, 0.75, round)) * smoothstep(0.01, 0.16, look.since) * smoothstep(0.02, 0.25, heat), 0.0);
        heat *= mix(0.42, 1.12, lump) * (1.0 + fold * 0.9 * smoothstep(0.03, 0.20, look.since));
        // soot that still glows hides little; it turns dark as it cools
        let dense = max(g.x - 0.015, 0.0) * mix(1.0, 0.12, smoothstep(0.03, 0.40, heat)) * mix(0.35, 1.0, smoothstep(0.15, 1.1, look.since)) * clamp(1.0 + curl * 1.7, 0.2, 2.4);
        if (dense <= 0.0 && g.y < 0.05) { continue; }
        let l = textureSampleLevel(gas_lit, samp, p, 0.0);
        let alpha = 1.0 - exp(-dense * len * 34.0 * look.thick);
        let day = look.smoke * (0.045 + 0.30 * l.y * l.y + 5.2 * l.x) * mix(0.55, 1.15, lump);
        let from_fire = gas_glow(look.fire, 0.55) * l.z * 0.20 * look.strength;
        light += through * alpha * (day + (look.smoke * 1.2 + 0.02) * from_fire);
        // fire shines by itself, and hides what is behind it a little
        light += through * mix(gas_glow(look.fire, heat), gas_glow(look.fire, max(heat, 0.62)) * smoothstep(0.02, 0.62, heat) * 0.6, fresh * (1.0 - smoothstep(0.5, 0.62, heat))) * look.strength * len * mix(17.0, 0.16, young) * mix(1.0, 0.35 + 1.9 * exp(-dot(from_middle, from_middle) * 14.0), young);
        through *= (1.0 - alpha) * exp(-len * mix(26.0, 13.0, young) * smoothstep(0.10, 0.55, heat));
    }
    return vec4f(light, through);
}

// How much daylight reaches a place on the ground through the gas: a little of it comes straight,
// most from all over.
fn gas_shadow(ground: vec3f, sun: vec3f, thick: f32) -> f32 {
    var a = 0.0; var b = 0.0; let len = 0.09;
    let from_ = ground / GAS_SPAN + vec3f(0.5, 0.0, 0.5);
    for (var i = 0; i < 20; i++) {
        let far = len * (f32(i) + 0.5) / GAS_SPAN;
        a += gas_thick(from_ + sun * far);
        b += gas_thick(from_ + vec3f(0.0, far, 0.0)) + 0.5 * gas_thick(from_ + vec3f(far * 1.5, far, 0.0)) + 0.5 * gas_thick(from_ + vec3f(-far * 1.5, far, 0.0))
           + 0.5 * gas_thick(from_ + vec3f(0.0, far, far * 1.5)) + 0.5 * gas_thick(from_ + vec3f(0.0, far, -far * 1.5));
    }
    return 0.30 + 0.28 * exp(-a * len * 6.0 * thick) + 0.42 * exp(-b * len * 1.1 * thick);
}
fn gas_thick(p: vec3f) -> f32 {
    if (any(p < vec3f(0.0)) || any(p > vec3f(1.0))) { return 0.0; }
    return textureSampleLevel(gas_now, samp, p, 0.0).x;
}
