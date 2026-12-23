// How far a picture moved between two moments: a coarse-to-fine Lucas-Kanade search.
// Motion is backward and in cells: what is now at p was at p - f one tick earlier.
@group(0) @binding(0) var samp: sampler;
@group(0) @binding(1) var now: texture_2d<f32>;
@group(0) @binding(2) var then: texture_2d<f32>;
@group(0) @binding(3) var guess: texture_2d<f32>;
@group(0) @binding(4) var out_a: texture_storage_2d<rgba16float, write>;
@group(0) @binding(5) var out_b: texture_storage_2d<rgba16float, write>;

// Half floats hold small squares badly, so colors are scaled up first.
const GAIN: f32 = 8.0;
// Below this much detail a cell follows its neighbors. It sits just above 8-bit color steps.
const CALM: f32 = 0.0064;
// Nine-cell bell curve, as five blended reads.
const REACH = array<f32, 3>(0.0, 1.3846154, 3.2307692);
const SHARE = array<f32, 3>(0.2270270, 0.3162162, 0.0702703);

fn seen(t: texture_2d<f32>, at: vec2f) -> vec4f { return textureSampleLevel(t, samp, at, 0.0); }
fn curve(c: vec4f) -> vec4f {
    let a = max(c.rgb, vec3f(0.0));
    return vec4f(select(1.055 * pow(a, vec3f(1.0 / 2.4)) - 0.055, a * 12.92, a <= vec3f(0.0031308)), c.a);
}
// The average of the layer's pixels under one cell.
fn shrink(id: vec2u) -> vec4f {
    let cells = vec2f(textureDimensions(out_a));
    let taps = clamp(vec2i(ceil(vec2f(textureDimensions(now)) / cells * 0.5 - 0.01)), vec2i(1), vec2i(8));
    var sum = vec4f(0.0);
    for (var y = 0; y < taps.y; y++) {
        for (var x = 0; x < taps.x; x++) {
            sum += seen(now, (vec2f(id) + (vec2f(vec2i(x, y)) + 0.5) / vec2f(taps)) / cells);
        }
    }
    return sum / f32(taps.x * taps.y);
}

@compute @workgroup_size(8, 8)
fn cs_shrink(@builtin(global_invocation_id) id: vec3u) { textureStore(out_a, id.xy, shrink(id.xy) * GAIN); }

@compute @workgroup_size(8, 8)
fn cs_shrink_linear(@builtin(global_invocation_id) id: vec3u) { textureStore(out_a, id.xy, curve(shrink(id.xy)) * GAIN); }

@compute @workgroup_size(8, 8)
fn cs_half(@builtin(global_invocation_id) id: vec3u) {
    let at = (vec2f(id.xy) + 0.5) / vec2f(textureDimensions(out_a));
    let px = 1.0 / vec2f(textureDimensions(now));
    let sum = seen(now, at + px * vec2f(-1.0, -1.0)) + seen(now, at + px * vec2f(1.0, -1.0))
        + seen(now, at + px * vec2f(-1.0, 1.0)) + seen(now, at + px);
    textureStore(out_a, id.xy, sum * 0.25);
}

// One cell's say in the answer: slopes times slopes, slopes times change, and the guess so far.
@compute @workgroup_size(8, 8)
fn cs_slopes(@builtin(global_invocation_id) id: vec3u) {
    let cells = vec2f(textureDimensions(out_a));
    let px = 1.0 / cells;
    let at = (vec2f(id.xy) + 0.5) * px;
    let f = seen(guess, at).xy * cells / vec2f(textureDimensions(guess));
    let back = at - f * px;
    let x = vec2f(px.x, 0.0);
    let y = vec2f(0.0, px.y);
    let gx = (seen(now, at + x) - seen(now, at - x) + seen(then, back + x) - seen(then, back - x)) * 0.25;
    let gy = (seen(now, at + y) - seen(now, at - y) + seen(then, back + y) - seen(then, back - y)) * 0.25;
    let change = seen(now, at) - seen(then, back);
    let want = gx * f.x + gy * f.y - change;
    // What came in from outside the canvas has no earlier place to compare with.
    let known = select(0.0, 1.0, all(back >= vec2f(0.0)) && all(back <= vec2f(1.0)));
    textureStore(out_a, id.xy, vec4f(dot(gx, gx), dot(gx, gy), dot(gy, gy), 0.0) * known);
    textureStore(out_b, id.xy, vec4f(vec2f(dot(gx, want), dot(gy, want)) * known, f));
}

fn blurred(t: texture_2d<f32>, at: vec2f, step: vec2f) -> vec4f {
    var sum = seen(t, at) * SHARE[0];
    for (var i = 1; i < 3; i++) {
        sum += (seen(t, at + step * REACH[i]) + seen(t, at - step * REACH[i])) * SHARE[i];
    }
    return sum;
}

@compute @workgroup_size(8, 8)
fn cs_gather(@builtin(global_invocation_id) id: vec3u) {
    let px = 1.0 / vec2f(textureDimensions(out_a));
    let at = (vec2f(id.xy) + 0.5) * px;
    textureStore(out_a, id.xy, blurred(now, at, vec2f(px.x, 0.0)));
    textureStore(out_b, id.xy, blurred(then, at, vec2f(px.x, 0.0)));
}

@compute @workgroup_size(8, 8)
fn cs_solve(@builtin(global_invocation_id) id: vec3u) {
    let px = 1.0 / vec2f(textureDimensions(out_a));
    let at = (vec2f(id.xy) + 0.5) * px;
    let g = blurred(now, at, vec2f(0.0, px.y));
    let b = blurred(then, at, vec2f(0.0, px.y));
    let xx = g.x + CALM;
    let yy = g.z + CALM;
    let want = b.xy + b.zw * CALM;
    let f = vec2f(yy * want.x - g.y * want.y, xx * want.y - g.y * want.x) / max(xx * yy - g.y * g.y, 1e-6);
    // Slopes only tell the truth nearby: a longer jump waits for the next round.
    let jump = f - b.zw;
    textureStore(out_a, id.xy, vec4f(b.zw + jump * min(1.0, 2.0 / max(length(jump), 1e-6)), 0.0, 0.0));
}

// How badly a motion (as a share of the canvas) explains the picture around a cell.
fn misfit(at: vec2f, f: vec2f, px: vec2f) -> f32 {
    var sum = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let p = at + vec2f(vec2i(x, y)) * 1.5 * px;
            let d = seen(now, p) - seen(then, p - f);
            sum += dot(d, d);
        }
    }
    return sum;
}

// The answer as a share of the canvas. Beside a moving shape two motions blur into one that is
// neither, so a cell takes a neighbor's when that fits clearly better. Where nothing explains the
// picture better than standing still does (a cut, new ground), it stands still.
@compute @workgroup_size(8, 8)
fn cs_done(@builtin(global_invocation_id) id: vec3u) {
    let px = 1.0 / vec2f(textureDimensions(out_a));
    let at = (vec2f(id.xy) + 0.5) * px;
    let calm = CALM * 9.0;
    var f = seen(guess, at).xy * px;
    var least = misfit(at, f, px);
    var bar = least * 0.6 - calm;
    for (var i = 0; i < 16; i++) {
        let turn = f32(i) * 0.785398;
        let far = select(7.0, 14.0, i >= 8);
        let other = seen(guess, at + vec2f(cos(turn), sin(turn)) * far * px).xy * px;
        let miss = misfit(at, other, px);
        if (miss < bar) {
            f = other;
            least = miss;
            bar = miss;
        }
    }
    let still = misfit(at, vec2f(0.0), px);
    let worse = (least - still) / (still + calm);
    textureStore(out_a, id.xy, vec4f(f * (1.0 - smoothstep(0.0, 1.0, worse)), 0.0, 0.0));
}
