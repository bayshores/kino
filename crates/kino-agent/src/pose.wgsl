// kino pose: made by the op `pose`; change it with that op, not here.
//! data pose
//! grid 128
//! still 0
// The layer as a sheet that hangs on bones and pins (pose_op.rs writes the list). Each place of
// the figure follows up to three of them, with weights that ran along the figure's own shape.
// Row 0: handles, where the cells start, the box's shape. Row 1: the figure's part of the box.
// Row 2: cells across and down, where the repeating part starts and how long it is.
// Then two rows a handle, the handles' keys (two rows each) and the cells, two a row.
struct Handle { a: vec2f, b: vec2f, to: vec2f, angle: f32, known: f32, z: f32 }
var<private> held: array<Handle, 64>;
var<private> ready: array<u32, 2>;
var<private> ready_at: f32;

fn turned(v: vec2f, angle: f32) -> vec2f {
    let c = cos(angle);
    let s = sin(angle);
    return vec2f(c * v.x - s * v.y, s * v.x + c * v.y);
}

// Where a handle is now: a smooth curve through its keys (time, turn, place; then how fast each).
fn track(first: i32, keys: i32, t: f32) -> vec3f {
    var low = 0;
    var high = keys - 1;
    while (low < high) {
        let mid = (low + high + 1) / 2;
        if (pose(first + mid * 2).x <= t) { low = mid; } else { high = mid - 1; }
    }
    let a = pose(first + low * 2);
    if (low + 1 >= keys || t <= a.x) { return a.yzw; }
    let b = pose(first + low * 2 + 2);
    let long = b.x - a.x;
    if (long <= 0.0) { return a.yzw; }
    let u = clamp((t - a.x) / long, 0.0, 1.0);
    let va = pose(first + low * 2 + 1).yzw * long;
    let vb = pose(first + low * 2 + 3).yzw * long;
    let d = b.yzw - a.yzw;
    return a.yzw + u * (va + u * ((3.0 * d - 2.0 * va - vb) + u * (va + vb - 2.0 * d)));
}

// A handle as it is now, worked out once a corner and only when the corner hangs on it.
fn handle(i: i32) -> Handle {
    let bit = 1u << u32(i & 31);
    if ((ready[i >> 5] & bit) == 0u) {
        ready[i >> 5] |= bit;
        let turns = pose(2).zw;
        var t = time;
        if (turns.y > 0.0 && t > turns.x) { t = turns.x + fract((t - turns.x) / turns.y) * turns.y; }
        let rest = pose(3 + i * 2);
        let more = pose(4 + i * 2);
        let now = track(i32(more.x), i32(more.y), t);
        held[i] = Handle(rest.xy, rest.zw, now.yz, now.x, more.z, more.w);
    }
    return held[i];
}

// The point of a handle nearest to `v`: along a bone, or the pin itself.
fn nearest(h: Handle, v: vec2f) -> vec2f {
    let d = h.b - h.a;
    let long = dot(d, d);
    if (long <= 1e-9) { return h.a; }
    return h.a + d * clamp(dot(v - h.a, d) / long, 0.0, 1.0);
}

// The place of the sheet in the figure at rest, in heights of the box.
fn at_rest(uv: vec2f) -> vec2f {
    let part = pose(1);
    return part.xy + uv * part.zw;
}

fn bend(uv: vec2f) -> vec3f {
    // An open shutter asks for one corner at two times.
    if (ready_at != time) { ready = array<u32, 2>(); ready_at = time; }
    let v = at_rest(uv);
    let many = vec2i(pose(2).xy);
    let g = clamp(uv * pose(2).xy - 0.5, vec2f(0.0), pose(2).xy - 1.0);
    let lo = vec2i(floor(g));
    let f = g - floor(g);
    var held_at: array<vec2f, 12>;
    var goes: array<vec2f, 12>;
    var share: array<f32, 12>;
    var p = vec2f(0.0);
    var q = vec2f(0.0);
    var turn = 0.0;
    var known = 0.0;
    var z = 0.0;
    for (var c = 0; c < 4; c++) {
        let step = vec2i(c & 1, c >> 1);
        let at = min(lo + step, many - 1);
        let near = mix(1.0 - f, f, vec2f(step));
        let n = at.y * many.x + at.x;
        let two = pose(i32(pose(0).y) + n / 2);
        let one = select(two.xy, two.zw, (n & 1) == 1);
        let who = i32(one.x);
        let how = i32(one.y);
        let ids = vec3i(who & 63, (who >> 6) & 63, (who >> 12) & 63);
        let first = f32(how & 4095) / 4095.0;
        let second = f32((how >> 12) & 4095) / 4095.0;
        let parts = vec3f(first, second, max(1.0 - first - second, 0.0)) * near.x * near.y;
        for (var k = 0; k < 3; k++) {
            let w = parts[k];
            if (w <= 0.0) { continue; }
            let h = handle(ids[k]);
            let here = nearest(h, v);
            let there = h.to + turned(here - h.a, h.angle);
            held_at[c * 3 + k] = here;
            goes[c * 3 + k] = there;
            share[c * 3 + k] = w;
            p += w * here;
            q += w * there;
            turn += w * h.known * h.angle;
            known += w * h.known;
            z += w * h.z;
        }
    }
    // Pins without a turn of their own get the best rigid one: moving least squares, the closed
    // form of Schaefer, McPhail and Warren (2006), here as one complex sum.
    if (known < 0.999) {
        var sum = vec2f(0.0);
        for (var i = 0; i < 12; i++) {
            let a = held_at[i] - p;
            let b = goes[i] - q;
            sum += share[i] * vec2f(dot(a, b), a.x * b.y - a.y * b.x);
        }
        if (dot(sum, sum) > 1e-16) { turn += (1.0 - known) * atan2(sum.y, sum.x); }
    }
    let to = q + turned(v - p, turn);
    return vec3f((vec2f(to.x / pose(0).z, to.y) - 0.5) * size, z * size.y * 0.0004);
}

// The figure, without the skin between two parts that moved apart.
fn paint(uv: vec2f) -> vec4f {
    let rest = at_rest(uv);
    var color = layer(vec2f(rest.x / pose(0).z, rest.y));
    let sx = dpdx(rest);
    let sy = dpdy(rest);
    let px = dpdx(place.xy) / size.y;
    let py = dpdy(place.xy) / size.y;
    let whole = sx.x * sy.y - sx.y * sy.x;
    let less = select(whole, 1e-12, abs(whole) < 1e-12);
    let a = (px * sy.y - py * sx.y) / less;
    let b = (py * sx.x - px * sy.x) / less;
    let e = dot(a, a) + dot(b, b);
    let area = a.x * b.y - a.y * b.x;
    let pulled = sqrt(0.5 * (e + sqrt(max(e * e - 4.0 * area * area, 0.0))));
    // Skin pulled long between two limbs goes. Nearly solid counts as solid: where two limbs cross,
    // see-through edges are not sorted.
    color.a = min(color.a / 0.9, 1.0) * (1.0 - smoothstep(3.5, 7.0, pulled));
    return color;
}
