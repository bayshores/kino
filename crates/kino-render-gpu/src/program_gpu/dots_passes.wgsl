// Finds which dots are near each other, and keeps solid ones apart (see dots.rs).
//
// Nothing here may depend on which GPU thread runs first. Each key is a dot's cell and then its own
// number, so sorting has one possible answer; after that every pass reads its neighbors in that
// order and writes only its own place.

struct Settings {
    // dots, keys to sort (a power of two; 0 when no dot meets another)
    count: u32,
    keys: u32,
    // 1 when there is a floor, so what lies lower counts as heavier and a pile stands
    piles: u32,
    spare: u32,
    // seconds a step, side of a cell (0: from the largest solid dot), how much of a dot is solid
    dt: f32,
    side: f32,
    solid: f32,
    bounce: f32,
    friction: f32,
    // in scene units from the layer's middle; very far away when there is none
    floor_at: f32,
    left: f32,
    right: f32,
}
struct Body {
    // where it goes on its own: x, y, turn; and the radius of the circle around it
    at: vec4f,
    // how fast: x, y, spin; and how much of that its program added in this step
    going: vec4f,
    // half its width and height, the radius of a round one (0: a box), 1 / its mass (0: not there)
    shape: vec4f,
    // where it was: x, y, turn; and 1 when it meets other dots
    old: vec4f,
}

@group(0) @binding(0) var<uniform> s: Settings;
// for the sorting passes: how long their runs are, and how far apart the two keys they compare
@group(0) @binding(1) var<uniform> stage: vec4u;
// `KKept` of kino-program's fly.wgsl, as eight vectors a dot
@group(0) @binding(2) var<storage, read_write> kept: array<vec4f>;
@group(0) @binding(3) var<storage, read_write> keys: array<u32>;
// where each cell's dots start, and then where they end
@group(0) @binding(4) var<storage, read_write> cells: array<u32>;
@group(0) @binding(5) var<storage, read_write> biggest: atomic<u32>;
@group(0) @binding(6) var<storage, read_write> near: array<vec4f>;
@group(0) @binding(7) var<storage, read_write> bodies: array<Body>;
// x, y, turn, and the most speed it may have or gain in this step: its own, or its share of the
// speed another one hit it with
@group(0) @binding(8) var<storage, read_write> poses: array<vec4f>;
@group(0) @binding(9) var<storage, read_write> moved: array<vec4f>;
@group(0) @binding(10) var<storage, read_write> speeds: array<vec4f>;

const CELLS: u32 = 65536u;
const NOBODY: u32 = 0xffffffffu;
// The most dots one dot looks at in a cell; of a fuller one it takes every so many.
const MOST: u32 = 16u;

fn is_here(i: u32) -> bool { return kept[i * 8u].w > 0.0 && kept[i * 8u + 7u].z >= 0.0; }
fn is_solid(i: u32) -> bool { return is_here(i) && kept[i * 8u + 7u].w >= 0.5; }
// Half a dot's width and height, and its radius when it is round.
fn shape_of(i: u32) -> vec3f {
    let share = select(1.0, s.solid, s.solid > 0.0);
    let h = max(abs(kept[i * 8u + 1u].w * kept[i * 8u + 6u].xy) * 0.5 * share, vec2f(1e-3));
    return vec3f(h, select(0.0, sqrt(h.x * h.y), kept[i * 8u + 3u].w >= 0.5));
}
fn reach_of(shape: vec3f) -> f32 { return select(length(shape.xy), shape.z, shape.z > 0.0); }
fn side() -> f32 {
    if (s.side > 0.0) { return s.side; }
    return max(bitcast<f32>(atomicLoad(&biggest)) * 2.1, 0.01);
}
fn cell_of(p: vec2f) -> vec2i { return vec2i(floor(p / side())); }
// Far apart cells share a number; whoever looks measures the distance too.
fn cell_key(c: vec2i) -> u32 { return (u32(c.y & 127) << 9u) | u32(c.x & 511); }

@compute @workgroup_size(256)
fn cs_clear(@builtin(global_invocation_id) id: vec3u) {
    cells[id.x] = 0u;
    if (id.x == 0u) { atomicStore(&biggest, 0u); }
}
@compute @workgroup_size(64)
fn cs_biggest(@builtin(global_invocation_id) id: vec3u) {
    if (id.x >= s.count || !is_solid(id.x)) { return; }
    // Bits of positive numbers sort as the numbers do, and the largest is the same in any order.
    atomicMax(&biggest, bitcast<u32>(reach_of(shape_of(id.x))));
}
@compute @workgroup_size(64)
fn cs_key(@builtin(global_invocation_id) id: vec3u) {
    let i = id.x;
    if (i >= s.keys) { return; }
    var key = NOBODY;
    if (i < s.count && select(is_solid(i), is_here(i), s.side > 0.0)) {
        key = (cell_key(cell_of(kept[i * 8u].xy)) << 16u) | i;
    }
    keys[i] = key;
}

// A bitonic sort: what fits in 1,024 keys inside one group, longer steps across groups.
var<workgroup> part: array<u32, 1024>;
@compute @workgroup_size(256)
fn cs_sort_run(@builtin(workgroup_id) group: vec3u, @builtin(local_invocation_index) me: u32) {
    let base = group.x * 1024u;
    for (var k = 0u; k < 4u; k++) { part[me * 4u + k] = keys[base + me * 4u + k]; }
    var span = stage.x;
    loop {
        var jump = min(span, 1024u) / 2u;
        loop {
            workgroupBarrier();
            for (var k = 0u; k < 2u; k++) {
                let n = me * 2u + k;
                let low = (n / jump) * jump * 2u + n % jump;
                let up = (((base + low) / span) & 1u) == 0u;
                let a = part[low];
                let b = part[low + jump];
                if ((a > b) == up) {
                    part[low] = b;
                    part[low + jump] = a;
                }
            }
            if (jump == 1u) { break; }
            jump /= 2u;
        }
        if (span >= 1024u) { break; }
        span *= 2u;
    }
    workgroupBarrier();
    for (var k = 0u; k < 4u; k++) { keys[base + me * 4u + k] = part[me * 4u + k]; }
}
@compute @workgroup_size(256)
fn cs_sort_far(@builtin(global_invocation_id) id: vec3u) {
    let n = id.x;
    if (n >= s.keys / 2u) { return; }
    let span = stage.x;
    let jump = stage.y;
    let low = (n / jump) * jump * 2u + n % jump;
    let up = ((low / span) & 1u) == 0u;
    let a = keys[low];
    let b = keys[low + jump];
    if ((a > b) == up) {
        keys[low] = b;
        keys[low + jump] = a;
    }
}
@compute @workgroup_size(64)
fn cs_ranges(@builtin(global_invocation_id) id: vec3u) {
    let n = id.x;
    if (n >= s.count) { return; }
    let key = keys[n];
    if (key == NOBODY) { return; }
    let cell = key >> 16u;
    var first = n == 0u;
    if (!first) { first = (keys[n - 1u] >> 16u) != cell; }
    if (first) { cells[cell] = n; }
    var last = n + 1u >= s.count;
    if (!last) { last = keys[n + 1u] == NOBODY || (keys[n + 1u] >> 16u) != cell; }
    if (last) { cells[cell + CELLS] = n + 1u; }
}
// Copies what `crowd` reads in the order of the cells.
@compute @workgroup_size(64)
fn cs_gather(@builtin(global_invocation_id) id: vec3u) {
    let n = id.x;
    if (n >= s.count) { return; }
    let key = keys[n];
    if (key == NOBODY) { return; }
    let i = key & 0xffffu;
    near[n * 2u] = vec4f(kept[i * 8u].xyz, bitcast<f32>(i));
    near[n * 2u + 1u] = vec4f(kept[i * 8u + 1u].xyz, 1.0);
}

@compute @workgroup_size(64)
fn cs_bodies(@builtin(global_invocation_id) id: vec3u) {
    let i = id.x;
    if (i >= s.count) { return; }
    let shape = shape_of(i);
    let at = vec3f(kept[i * 8u].xy, kept[i * 8u + 2u].z);
    let going = vec3f(kept[i * 8u + 1u].xy, kept[i * 8u + 3u].z);
    var b: Body;
    b.at = vec4f(at, reach_of(shape));
    b.going = vec4f(going, kept[i * 8u + 7u].z);
    b.shape = vec4f(shape, select(0.0, 1.0 / (shape.x * shape.y * 4.0), is_here(i)));
    b.old = vec4f(at - going * s.dt, select(0.0, 1.0, is_solid(i)));
    bodies[i] = b;
    poses[i] = vec4f(at, length(going.xy));
}

fn cross2(a: vec2f, b: vec2f) -> f32 { return a.x * b.y - a.y * b.x; }
fn turned(v: vec2f, a: f32) -> vec2f {
    let c = cos(a);
    let n = sin(a);
    return vec2f(c * v.x - n * v.y, n * v.x + c * v.y);
}
// 1 / how hard it is to turn.
fn ease_of(shape: vec4f) -> f32 {
    if (shape.z > 0.0) { return shape.w * 2.0 / (shape.z * shape.z); }
    return shape.w * 3.0 / dot(shape.xy, shape.xy);
}

struct Touch {
    // from the second dot to the first
    n: vec2f,
    // where they touch and how deep; far below 0 where they do not
    a: vec3f,
    b: vec3f,
}
const APART: vec3f = vec3f(0.0, 0.0, -1e9);

// A round dot at `c` against a box.
fn round_on_box(c: vec2f, r: f32, box: vec4f, pose: vec4f) -> Touch {
    let q = turned(c - pose.xy, -pose.z);
    let closest = clamp(q, -box.xy, box.xy);
    let gap = q - closest;
    let far = length(gap);
    var n: vec2f;
    var deep: f32;
    if (far > 1e-5) {
        n = gap / far;
        deep = r - far;
    } else {
        let room = box.xy - abs(q);
        let x = vec2f(select(-1.0, 1.0, q.x >= 0.0), 0.0);
        let y = vec2f(0.0, select(-1.0, 1.0, q.y >= 0.0));
        n = select(y, x, room.x < room.y);
        deep = r + min(room.x, room.y);
    }
    return Touch(turned(n, pose.z), vec3f(pose.xy + turned(closest, pose.z), deep), APART);
}
// Two boxes: the axis they overlap least on, then the edge that lies against it, cut to its width.
fn box_on_box(ha: vec2f, pa: vec4f, hb: vec2f, pb: vec4f) -> Touch {
    let between = pa.xy - pb.xy;
    var axes = array<vec2f, 4>(turned(vec2f(1.0, 0.0), pb.z), turned(vec2f(0.0, 1.0), pb.z),
                               turned(vec2f(1.0, 0.0), pa.z), turned(vec2f(0.0, 1.0), pa.z));
    var least = 1e9;
    var which = 0u;
    for (var k = 0u; k < 4u; k++) {
        let u = axes[k];
        let ra = ha.x * abs(dot(u, axes[2])) + ha.y * abs(dot(u, axes[3]));
        let rb = hb.x * abs(dot(u, axes[0])) + hb.y * abs(dot(u, axes[1]));
        let over = ra + rb - abs(dot(between, u));
        // A little better is not better, so the chosen axis does not flip from step to step.
        if (over < least - 0.02 * min(ra, rb) * f32(min(k, 1u))) {
            least = over;
            which = k;
        }
    }
    var out = Touch(axes[which], APART, APART);
    if (dot(between, out.n) < 0.0) { out.n = -out.n; }
    // The one whose side it is, and the other one, which `m` points to.
    let on_b = which < 2u;
    let m = select(-out.n, out.n, on_b);
    let host = select(pa.xy, pb.xy, on_b);
    let hh = select(ha, hb, on_b);
    let guest = select(pb.xy, pa.xy, on_b);
    let gh = select(hb, ha, on_b);
    let first = select(0u, 2u, on_b);
    let gx = axes[first];
    let gy = axes[first + 1u];
    let flat_x = (which & 1u) == 0u;
    let up = select(hh.y, hh.x, flat_x);
    let wide = select(hh.x, hh.y, flat_x);
    var middle: vec2f;
    var along: vec2f;
    if (abs(dot(gx, m)) > abs(dot(gy, m))) {
        middle = guest - gx * gh.x * sign(dot(gx, m));
        along = gy * gh.y;
    } else {
        middle = guest - gy * gh.y * sign(dot(gy, m));
        along = gx * gh.x;
    }
    let t = vec2f(-m.y, m.x);
    let start = dot(middle - along - host, t);
    let run_by = dot(along, t) * 2.0;
    var low = 0.0;
    var high = 1.0;
    if (abs(run_by) > 1e-6) {
        let one = (-wide - start) / run_by;
        let two = (wide - start) / run_by;
        low = clamp(min(one, two), 0.0, 1.0);
        high = clamp(max(one, two), 0.0, 1.0);
    }
    let p = middle + along * (low * 2.0 - 1.0);
    let q = middle + along * (high * 2.0 - 1.0);
    // No deeper than the axis says, which is below 0 when they are apart.
    out.a = vec3f(p, min(up - dot(p - host, m), least));
    out.b = vec3f(q, min(up - dot(q - host, m), least));
    return out;
}
// How `i` touches `j`. Both ask in the same order, so they get the same answer.
fn touch(i: u32, pi: vec4f, j: u32, pj: vec4f) -> Touch {
    let flip = i > j;
    let sa = select(bodies[i].shape, bodies[j].shape, flip);
    let sb = select(bodies[j].shape, bodies[i].shape, flip);
    let pa = select(pi, pj, flip);
    let pb = select(pj, pi, flip);
    var out: Touch;
    if (sa.z > 0.0 && sb.z > 0.0) {
        let gap = pa.xy - pb.xy;
        let far = length(gap);
        // Two in one place part sideways, each pair its own way.
        let a = f32(min(i, j)) * 2.399963;
        out.n = select(vec2f(cos(a), sin(a)), gap / max(far, 1e-6), far > 1e-4);
        out.a = vec3f(pb.xy + out.n * sb.z, sa.z + sb.z - far);
        out.b = APART;
    } else if (sa.z > 0.0) {
        out = round_on_box(pa.xy, sa.z, sb, pb);
    } else if (sb.z > 0.0) {
        out = round_on_box(pb.xy, sb.z, sa, pa);
        out.n = -out.n;
    } else {
        out = box_on_box(sa.xy, pa, sb.xy, pb);
    }
    if (flip) { out.n = -out.n; }
    return out;
}

// How far one touch at `p` (and how deep) moves a dot: x, y, turn. `shape`, `pose` and `old` are the
// dot's own, the last three those of what it touches (all 0 for the ground).
fn answer(p: vec3f, n: vec2f, shape: vec4f, pose: vec4f, old: vec4f,
          other: vec4f, other_pose: vec4f, other_old: vec4f) -> vec3f {
    var tj = 0.0;
    if (other.w > 0.0) { tj = ease_of(other); }
    return answer_by(p, n, n.y, vec2f(shape.w, ease_of(shape)), pose, old, vec2f(other.w, tj), other_pose, other_old);
}
// The same from 1 / the mass and 1 / how hard it is to turn of each. `below` is 1 when this one is
// right under the other and -1 when it is on top: one number for all spots where the two touch, or
// a pair that hooks into each other lifts itself.
fn answer_by(p: vec3f, n: vec2f, below: f32, own: vec2f, pose: vec4f, old: vec4f,
             other: vec2f, other_pose: vec4f, other_old: vec4f) -> vec3f {
    let ri = p.xy - pose.xy;
    let rj = p.xy - other_pose.xy;
    let ti = own.y;
    let tj = other.y;
    // In a pile the lower one gives way less, or the pile sinks into itself.
    var mine = 1.0;
    var its = 1.0;
    if (s.piles == 1u) {
        its = mix(1.0, 0.2, max(-below, 0.0));
        mine = mix(1.0, 0.2, max(below, 0.0));
    }
    let ci = cross2(ri, n);
    let cj = cross2(rj, n);
    let push = p.z / ((own.x + ci * ci * ti) * mine + (other.x + cj * cj * tj) * its);
    var out = vec3f(n * push * own.x, ci * push * ti) * mine;
    let t = vec2f(-n.y, n.x);
    let di = pose - old;
    let dj = other_pose - other_old;
    let slid = dot(di.xy + vec2f(-ri.y, ri.x) * di.z - dj.xy - vec2f(-rj.y, rj.x) * dj.z, t);
    let ki = cross2(ri, t);
    let kj = cross2(rj, t);
    let stop = -slid / ((own.x + ki * ki * ti) * mine + (other.x + kj * kj * tj) * its);
    let held = clamp(stop, -push * s.friction, push * s.friction);
    out += vec3f(t * held * own.x, ki * held * ti) * mine;
    return out;
}
// Half of what a dot takes up across and down as it is turned.
fn spread_of(shape: vec4f, turn: f32) -> vec2f {
    if (shape.z > 0.0) { return vec2f(shape.z); }
    let c = abs(cos(turn));
    let n = abs(sin(turn));
    return vec2f(c * shape.x + n * shape.y, n * shape.x + c * shape.y);
}

@compute @workgroup_size(64)
fn cs_solve(@builtin(global_invocation_id) id: vec3u) {
    let i = id.x;
    if (i >= s.count) { return; }
    let me = bodies[i];
    var pose = poses[i];
    if (me.shape.w == 0.0) { moved[i] = pose; return; }
    var sum = vec3f(0.0);
    var met = 0.0;
    if (s.keys > 0u && me.old.w > 0.5) {
        let cell = cell_of(me.at.xy);
        for (var k = 0; k < 9; k++) {
            let key = cell_key(cell + vec2i(k % 3 - 1, k / 3 - 1));
            let first = cells[key];
            let end = cells[key + CELLS];
            if (end <= first) { continue; }
            let every = (end - first + MOST - 1u) / MOST;
            for (var n = first + i % every; n < end; n += every) {
                let j = keys[n] & 0xffffu;
                if (j == i) { continue; }
                let it = bodies[j];
                let op = poses[j];
                let gap = pose.xy - op.xy;
                let room = me.at.w + it.at.w;
                if (dot(gap, gap) >= room * room) { continue; }
                let hit = touch(i, pose, j, op);
                var one = vec3f(0.0);
                var points = 0.0;
                if (hit.a.z > 0.0) {
                    one += answer(hit.a, hit.n, me.shape, pose, me.old, it.shape, op, it.old);
                    points += 1.0;
                }
                if (hit.b.z > 0.0) {
                    one += answer(hit.b, hit.n, me.shape, pose, me.old, it.shape, op, it.old);
                    points += 1.0;
                }
                if (points > 0.0) {
                    sum += one / points;
                    met += 1.0;
                    let share = me.shape.w / (me.shape.w + it.shape.w);
                    pose.w = max(pose.w, dot(it.going.xy - me.going.xy, hit.n) * share);
                }
            }
        }
    }
    if (met > 0.0) {
        let step_by = sum * min(1.0, 2.0 / met);
        pose = vec4f(pose.xy + step_by.xy, pose.z + clamp(step_by.z, -0.3, 0.3), pose.w);
    }
    // The floor stops what came from above it, corner by corner, and nothing ends below it.
    if (me.old.y <= s.floor_at) {
        var lift = vec3f(0.0);
        var low = 0.0;
        let corners = select(4, 1, me.shape.z > 0.0);
        for (var k = 0; k < corners; k++) {
            var r = vec2f(0.0, me.shape.z);
            if (corners == 4) {
                let which = vec2f(select(-1.0, 1.0, (k & 1) == 1), select(-1.0, 1.0, k >= 2));
                r = turned(me.shape.xy * which, pose.z);
            }
            let deep = pose.y + r.y - s.floor_at;
            if (deep > 0.0) {
                lift += answer(vec3f(pose.xy + r, deep), vec2f(0.0, -1.0), me.shape, pose, me.old,
                               vec4f(0.0), vec4f(0.0), vec4f(0.0));
                low += 1.0;
            }
        }
        if (low > 0.0) {
            lift /= low;
            pose = vec4f(pose.xy + lift.xy, pose.z + clamp(lift.z, -0.3, 0.3), pose.w);
        }
        pose.y = min(pose.y, s.floor_at - spread_of(me.shape, pose.z).y);
    }
    let across = spread_of(me.shape, pose.z).x;
    // One that starts across a wall goes no deeper and eases in, instead of jumping by half its width.
    let ease = across * 0.1;
    if (me.old.x >= s.left) { pose.x = max(pose.x, min(s.left + across, me.old.x + ease)); }
    if (me.old.x <= s.right) { pose.x = min(pose.x, max(s.right - across, me.old.x - ease)); }
    moved[i] = pose;
}

fn no_faster(v: vec2f, most: f32) -> vec2f { return v * min(1.0, most / max(length(v), 1e-6)); }

// How fast each dot goes now that others are in its way. Making room for another one is no speed, so
// dots that start or land inside each other do not burst apart.
@compute @workgroup_size(64)
fn cs_speeds(@builtin(global_invocation_id) id: vec3u) {
    let i = id.x;
    if (i >= s.count) { return; }
    let me = bodies[i];
    let pose = poses[i];
    let push = (pose.xyz - me.at.xyz) / s.dt;
    let v = no_faster(me.going.xy + no_faster(push.xy, pose.w), pose.w);
    let most = pose.w / max(me.at.w, 1e-3) + abs(me.going.z);
    speeds[i] = vec4f(v, clamp(me.going.z + push.z, -most, most), 0.0);
}

// What a hit gives back, and then the dot is written where the others left it.
@compute @workgroup_size(64)
fn cs_done(@builtin(global_invocation_id) id: vec3u) {
    let i = id.x;
    if (i >= s.count) { return; }
    let me = bodies[i];
    if (me.shape.w == 0.0) { return; }
    let pose = poses[i];
    var v = speeds[i].xyz;
    // Slower than this it only rests: its own weight brought it here within the step.
    let calm = 2.0 * max(me.going.w, 0.0) + 1.0;
    if (s.bounce > 0.0 && s.keys > 0u && me.old.w > 0.5) {
        var sum = vec2f(0.0);
        var met = 0.0;
        let cell = cell_of(me.at.xy);
        for (var k = 0; k < 9; k++) {
            let key = cell_key(cell + vec2i(k % 3 - 1, k / 3 - 1));
            let first = cells[key];
            let end = cells[key + CELLS];
            if (end <= first) { continue; }
            let every = (end - first + MOST - 1u) / MOST;
            for (var n = first + i % every; n < end; n += every) {
                let j = keys[n] & 0xffffu;
                if (j == i) { continue; }
                let it = bodies[j];
                let op = poses[j];
                let gap = pose.xy - op.xy;
                let slack = 0.05 * min(me.at.w, it.at.w);
                let room = me.at.w + it.at.w + slack;
                if (dot(gap, gap) >= room * room) { continue; }
                let hit = touch(i, pose, j, op);
                if (max(hit.a.z, hit.b.z) < -slack) { continue; }
                let came = dot(me.going.xy - it.going.xy, hit.n);
                if (came > -calm - 2.0 * max(it.going.w, 0.0)) { continue; }
                let leaves = dot(v.xy - speeds[j].xy, hit.n);
                let lacks = max(-came * s.bounce - leaves, 0.0);
                sum += hit.n * lacks * me.shape.w / (me.shape.w + it.shape.w);
                met += 1.0;
            }
        }
        if (met > 0.0) { v = vec3f(no_faster(v.xy + sum / met, pose.w), v.z); }
    }
    // Where it was going counts too: being turned by the floor can lift it clear of it.
    let spread = spread_of(me.shape, pose.z);
    let went = spread_of(me.shape, me.at.z);
    let low = max(pose.y + spread.y, me.at.y + went.y);
    let left = min(pose.x - spread.x, me.at.x - went.x);
    let right = max(pose.x + spread.x, me.at.x + went.x);
    if (me.old.y <= s.floor_at && low >= s.floor_at - 1e-2 && me.going.y > calm) {
        v.y = min(v.y, -me.going.y * s.bounce);
    }
    if (me.old.x >= s.left && left <= s.left + 1e-2 && me.going.x < -calm) {
        v.x = max(v.x, -me.going.x * s.bounce);
    }
    if (me.old.x <= s.right && right >= s.right - 1e-2 && me.going.x > calm) {
        v.x = min(v.x, -me.going.x * s.bounce);
    }
    // A number that is none starts the dot again.
    if (!(dot(pose.xyz, pose.xyz) + dot(v, v) < 1e14)) { kept[i * 8u].w = 0.0; return; }
    kept[i * 8u] = vec4f(pose.xy, kept[i * 8u].zw);
    kept[i * 8u + 1u] = vec4f(v.xy, kept[i * 8u + 1u].zw);
    kept[i * 8u + 2u].z = pose.z;
    kept[i * 8u + 3u].z = v.z;
}
