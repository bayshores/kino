// Letters as solid bodies: each one is up to 24 circles that cover its ink (cover.rs), with the
// ink's own weight and middle. Read after dots_passes.wgsl, whose search and answers it uses.
//
// The program moves a letter by the middle of its ink box; here it moves by the middle of its
// weight, so one that stands on its edge tips over the way it should.

struct Letter {
    // where the middle of its weight goes on its own: x, y, turn; and how far its circles reach
    at: vec4f,
    // how fast: x, y, spin; and how much of that its program added in this step
    going: vec4f,
    // where it was: x, y, turn; and 1 when it meets other letters
    old: vec4f,
    // 1 / its mass (0: not there), 1 / how hard it is to turn, its circles, and the radius of a
    // round one, which is a single circle
    mass: vec4f,
    // from shares of its ink box to scene units: across, down, and for radii
    scale: vec4f,
    // how far left and right it reached where it was
    held: vec4f,
}
// The input that letters land on.
struct Rock {
    // from this layer's uv to the canvas, and to the uv where that spot of the rock was a tick ago
    to_canvas: mat3x3f,
    was: mat3x3f,
    // this layer's size, and the scene's
    size: vec4f,
    // 1 when there is one, how much of the tick is still to come, one step's share of a tick, and
    // one cell of its field in scene units
    now: vec4f,
}

@group(0) @binding(11) var<storage, read_write> letters: array<Letter>;
// For each letter its weight (middle, ink, spread) and then its circles, in shares of its ink box.
@group(0) @binding(12) var<storage, read> covers: array<vec4f>;
@group(0) @binding(13) var<uniform> rock: Rock;
@group(0) @binding(14) var field: texture_2d<f32>;
@group(0) @binding(15) var smooth_field: sampler;

const CIRCLES: u32 = 24u;
const COVER: u32 = 25u;
// A letter that others hold loses a little speed at every step while it goes slower than REST times
// what its own weight adds in a step, down to HOLD of it when it hardly goes, and lies still below
// STILL times that. Without this a heap creeps for seconds.
const REST: f32 = 12.0;
const HOLD: f32 = 0.97;
const STILL: f32 = 0.4;
// Letters looked at in one cell, and the most one letter is measured against circle by circle.
const MOST_IN_CELL: u32 = 64u;
const MOST_NEAR: u32 = 24u;

// A circle of letter `i` before it is turned, from the middle of its weight.
fn circle_of(i: u32, k: u32) -> vec3f {
    if (letters[i].mass.w > 0.0) { return vec3f(0.0, 0.0, letters[i].mass.w); }
    let c = covers[i * COVER + 1u + k].xyz;
    return vec3f(c.xy - covers[i * COVER].xy, c.z) * letters[i].scale.xyz;
}
struct Turn { c: f32, s: f32 }
fn turn_of(a: f32) -> Turn { return Turn(cos(a), sin(a)); }
fn by(t: Turn, v: vec2f) -> vec2f { return vec2f(t.c * v.x - t.s * v.y, t.s * v.x + t.c * v.y); }

var<private> mine: array<vec3f, 24>;
fn lay(i: u32, pose: vec4f) {
    let t = turn_of(pose.z);
    for (var k = 0u; k < u32(letters[i].mass.z); k++) {
        let c = circle_of(i, k);
        mine[k] = vec3f(pose.xy + by(t, c.xy), c.z);
    }
}

// Which circles of the letter laid out last reach into a circle, one bit each.
fn those_near(at: vec2f, reach: f32, circles: u32) -> u32 {
    var out = 0u;
    for (var k = 0u; k < circles; k++) {
        let gap = mine[k].xy - at;
        let room = mine[k].z + reach;
        out |= select(0u, 1u << k, dot(gap, gap) < room * room);
    }
    return out;
}

@compute @workgroup_size(64)
fn cs_letters(@builtin(global_invocation_id) id: vec3u) {
    let i = id.x;
    if (i >= s.count) { return; }
    let shape = shape_of(i);
    let share = select(1.0, s.solid, s.solid > 0.0);
    let wide = kept[i * 8u + 1u].w * kept[i * 8u + 6u].xy * share;
    let area = shape.x * shape.y * 4.0;
    let weight = covers[i * COVER];
    var l: Letter;
    l.scale = vec4f(wide, sqrt(area), 0.0);
    var circles = 0u;
    while (circles < CIRCLES && covers[i * COVER + 1u + circles].z > 0.0) { circles++; }
    var ink = max(weight.z, 0.01);
    var spread = max(weight.w, 1e-3) * area;
    // One without ink of its own to stand on is round.
    if (shape.z > 0.0 || circles == 0u) {
        l.mass.w = max(shape.z, min(shape.x, shape.y));
        l.scale = vec4f(0.0);
        circles = 1u;
        ink = 1.0;
        spread = l.mass.w * l.mass.w * 0.5;
    }
    l.mass.x = select(0.0, 1.0 / (area * ink), is_here(i));
    l.mass.y = l.mass.x / spread;
    l.mass.z = f32(circles);
    let at = vec3f(kept[i * 8u].xy, kept[i * 8u + 2u].z);
    let going = vec3f(kept[i * 8u + 1u].xy, kept[i * 8u + 3u].z);
    let old = at - going * s.dt;
    let middle = weight.xy * l.scale.xy;
    l.at = vec4f(at.xy + turned(middle, at.z), at.z, 0.0);
    l.old = vec4f(old.xy + turned(middle, old.z), old.z, select(0.0, 1.0, is_solid(i)));
    l.going = vec4f((l.at.xy - l.old.xy) / s.dt, going.z, kept[i * 8u + 7u].z);
    letters[i] = l;
    var held = vec2f(1e9, -1e9);
    var reach = 0.0;
    lay(i, l.old);
    for (var k = 0u; k < circles; k++) {
        held = vec2f(min(held.x, mine[k].x - mine[k].z), max(held.y, mine[k].x + mine[k].z));
        reach = max(reach, distance(mine[k].xy, l.old.xy) + mine[k].z);
    }
    letters[i].at.w = reach;
    letters[i].held = vec4f(held, 0.0, 0.0);
    poses[i] = vec4f(l.at.xyz, length(l.going.xy));
}

// The cell the search has letter `i` in: that of the middle of its ink box.
fn home_cell(i: u32) -> vec2i {
    let l = letters[i];
    return cell_of(l.at.xy - turned(covers[i * COVER].xy * l.scale.xy, l.at.z));
}

// The way out for two circles whose middles are `gap` apart. When one is mostly inside the other,
// as after a fast step through a thin stroke, the letters part by their middles instead.
fn way_out(gap: vec2f, least: f32, deep: f32, between: vec2f, i: u32, j: u32) -> vec2f {
    let a = f32(min(i, j)) * 2.399963;
    let any = select(vec2f(cos(a), sin(a)), vec2f(-cos(a), -sin(a)), i > j);
    let apart = select(any, between / max(length(between), 1e-6), length(between) > 1e-4);
    let n = gap / max(length(gap), 1e-6) + apart * 4.0 * clamp(deep / least - 0.6, 0.0, 1.0);
    return select(apart, n / max(length(n), 1e-6), length(n) > 1e-4);
}

// Where `p`, from this layer's middle, is on the canvas.
fn rock_uv(p: vec2f) -> vec2f {
    let c = rock.to_canvas * vec3f(p / rock.size.xy + 0.5, 1.0);
    return select(vec2f(-1.0), c.xy / c.z, c.z > 1e-6);
}
// Signed distance to the rock, in scene units.
fn rock_far(uv: vec2f) -> f32 { return textureSampleLevel(field, smooth_field, uv, 0.0).x; }
// How far the spot of the rock at `p` moved in this tick.
fn rock_move(p: vec2f) -> vec2f {
    let c = rock.was * vec3f(p / rock.size.xy + 0.5, 1.0);
    if (abs(c.z) < 1e-6) { return vec2f(0.0); }
    let went = p - (c.xy / c.z - 0.5) * rock.size.xy;
    return select(vec2f(0.0), went, dot(went, went) < 1e12);
}
// The way out of the rock for a circle, and how deep it is in; below 0 when it is not.
fn rock_hit(c: vec3f) -> vec3f {
    let p = c.xy + rock_move(c.xy) * rock.now.y;
    let uv = rock_uv(p);
    // Only what is in the picture has a shape.
    if (any(uv < vec2f(0.0)) || any(uv > vec2f(1.0))) { return vec3f(0.0, -1.0, -1.0); }
    let far = rock_far(uv);
    let h = max(rock.now.w * 1.5, c.z * 0.4);
    let slope = vec2f(rock_far(rock_uv(p + vec2f(h, 0.0))) - rock_far(rock_uv(p - vec2f(h, 0.0))),
                      rock_far(rock_uv(p + vec2f(0.0, h))) - rock_far(rock_uv(p - vec2f(0.0, h))));
    let n = select(vec2f(0.0, -1.0), slope / max(length(slope), 1e-6), length(slope) > 1e-3 * h);
    // The field measures on the canvas; this is how long one unit of this layer is there.
    let scale = length((rock_uv(p + n * h) - uv) * rock.size.zw) / h;
    return vec3f(n, min(c.z - far / max(scale, 1e-4), c.z * 2.0));
}

fn bounded(step_by: vec3f) -> vec3f { return vec3f(step_by.xy, clamp(step_by.z, -0.3, 0.3)); }

@compute @workgroup_size(64)
fn cs_letters_solve(@builtin(global_invocation_id) id: vec3u) {
    let i = id.x;
    if (i >= s.count) { return; }
    let me = letters[i];
    var pose = poses[i];
    if (me.mass.x == 0.0) { moved[i] = pose; return; }
    let circles = u32(me.mass.z);
    lay(i, pose);
    var sum = vec3f(0.0);
    var met = 0.0;
    if (s.keys > 0u && me.old.w > 0.5) {
        let cell = home_cell(i);
        var looked = 0u;
        for (var k = 0; k < 9; k++) {
            let key = cell_key(cell + vec2i(k % 3 - 1, k / 3 - 1));
            let first = cells[key];
            let end = cells[key + CELLS];
            if (end <= first) { continue; }
            let every = (end - first + MOST_IN_CELL - 1u) / MOST_IN_CELL;
            for (var n = first + i % every; n < end && looked < MOST_NEAR; n += every) {
                let j = keys[n] & 0xffffu;
                if (j == i) { continue; }
                let it = letters[j];
                let op = poses[j];
                let between = pose.xy - op.xy;
                let room = me.at.w + it.at.w;
                if (dot(between, between) >= room * room) { continue; }
                looked++;
                let close = those_near(op.xy, it.at.w, circles);
                if (close == 0u) { continue; }
                let t = turn_of(op.z);
                let below = between.y / max(length(between), 1e-6);
                var push = vec3f(0.0);
                var weight = 0.0;
                var away = vec2f(0.0);
                for (var b = 0u; b < u32(it.mass.z); b++) {
                    let c = circle_of(j, b);
                    let there = op.xy + by(t, c.xy);
                    let near_me = there - pose.xy;
                    if (dot(near_me, near_me) >= (me.at.w + c.z) * (me.at.w + c.z)) { continue; }
                    for (var left = close; left != 0u; left &= left - 1u) {
                        let a = firstTrailingBit(left);
                        let gap = mine[a].xy - there;
                        let both = mine[a].z + c.z;
                        if (dot(gap, gap) >= both * both) { continue; }
                        let deep = both - length(gap);
                        let out = way_out(gap, min(mine[a].z, c.z), deep, between, i, j);
                        let p = there + gap * ((c.z - deep * 0.5) / max(length(gap), 1e-6));
                        push += answer_by(vec3f(p, deep), out, below, me.mass.xy, pose, me.old,
                                          it.mass.xy, op, it.old) * deep;
                        away += out * deep;
                        weight += deep;
                    }
                }
                if (weight > 0.0) {
                    sum += push / weight;
                    met += 1.0;
                    let share = me.mass.x / (me.mass.x + it.mass.x);
                    pose.w = max(pose.w, dot(it.going.xy - me.going.xy, away / weight) * share);
                }
            }
        }
    }
    if (met > 0.0) {
        pose = vec4f(pose.xyz + bounded(sum * min(1.0, 2.0 / met)), pose.w);
        lay(i, pose);
    }
    if (rock.now.x > 0.5) {
        var push = vec3f(0.0);
        var weight = 0.0;
        for (var a = 0u; a < circles; a++) {
            let hit = rock_hit(mine[a]);
            if (hit.z <= 0.0) { continue; }
            let its = rock_move(mine[a].xy) * rock.now.z;
            let p = mine[a].xy - hit.xy * (mine[a].z - hit.z);
            push += answer_by(vec3f(p, hit.z), hit.xy, 0.0, me.mass.xy, pose, me.old,
                              vec2f(0.0), vec4f(its, 0.0, 0.0), vec4f(0.0)) * hit.z;
            weight += hit.z;
            pose.w = max(pose.w, dot(its / s.dt - me.going.xy, hit.xy));
        }
        if (weight > 0.0) {
            pose = vec4f(pose.xyz + bounded(push / weight), pose.w);
            lay(i, pose);
        }
    }
    // The floor and the walls stop what came from inside them, and nothing ends beyond them.
    let above = me.old.y <= s.floor_at;
    let right_of = me.old.x >= s.left;
    let left_of = me.old.x <= s.right;
    for (var side = 0; side < 3; side++) {
        var n = vec2f(0.0, -1.0);
        var at = -s.floor_at;
        var on = above;
        if (side == 1) { n = vec2f(1.0, 0.0); at = s.left; on = right_of && me.held.x >= s.left - 0.5; }
        if (side == 2) { n = vec2f(-1.0, 0.0); at = -s.right; on = left_of && me.held.y <= s.right + 0.5; }
        if (!on) { continue; }
        var push = vec3f(0.0);
        var weight = 0.0;
        for (var a = 0u; a < circles; a++) {
            let deep = at + mine[a].z - dot(mine[a].xy, n);
            if (deep <= 0.0) { continue; }
            push += answer_by(vec3f(mine[a].xy - n * mine[a].z, deep), n, 0.0, me.mass.xy, pose, me.old,
                              vec2f(0.0), vec4f(0.0), vec4f(0.0)) * deep;
            weight += deep;
        }
        if (weight > 0.0) {
            pose = vec4f(pose.xyz + bounded(push / weight), pose.w);
            lay(i, pose);
        }
    }
    var down = -1e9;
    var left = 1e9;
    var right = -1e9;
    for (var a = 0u; a < circles; a++) {
        down = max(down, mine[a].y + mine[a].z);
        left = min(left, mine[a].x - mine[a].z);
        right = max(right, mine[a].x + mine[a].z);
    }
    if (above) { pose.y -= max(down - s.floor_at, 0.0); }
    // One that starts across a wall eases in, instead of jumping by half its width.
    let ease = me.at.w * 0.1;
    if (right_of) { pose.x = max(pose.x, min(pose.x + max(s.left - left, 0.0), me.old.x + ease)); }
    if (left_of) { pose.x = min(pose.x, max(pose.x - max(right - s.right, 0.0), me.old.x - ease)); }
    moved[i] = pose;
}

// How fast each letter goes now that others are in its way (see `cs_speeds`).
@compute @workgroup_size(64)
fn cs_letters_speeds(@builtin(global_invocation_id) id: vec3u) {
    let i = id.x;
    if (i >= s.count) { return; }
    let me = letters[i];
    let pose = poses[i];
    let push = (pose.xyz - me.at.xyz) / s.dt;
    let v = no_faster(me.going.xy + no_faster(push.xy, pose.w), pose.w);
    let most = pose.w / max(me.at.w, 1e-3) + abs(me.going.z);
    speeds[i] = vec4f(v, clamp(me.going.z + push.z, -most, most), 0.0);
}

fn speed_at(v: vec3f, r: vec2f) -> vec2f { return v.xy + vec2f(-r.y, r.x) * v.z; }
// What a hit at `p` gives back on top of the speed `v` the letter has left.
fn rebound(v: vec3f, me: Letter, p: vec2f, n: vec2f, its_going: vec2f, its_now: vec2f, its_mass: f32,
           calm: f32) -> vec3f {
    let r = p - me.at.xy;
    let came = dot(speed_at(me.going.xyz, r) - its_going, n);
    if (came > -calm) { return vec3f(0.0); }
    let lacks = max(-came * s.bounce - dot(speed_at(v, r) - its_now, n), 0.0);
    let c = cross2(r, n);
    let hit = lacks / (me.mass.x + c * c * me.mass.y + its_mass);
    return vec3f(n * hit * me.mass.x, c * hit * me.mass.y);
}

// What hits give back, and then the letter is written where the others left it.
@compute @workgroup_size(64)
fn cs_letters_done(@builtin(global_invocation_id) id: vec3u) {
    let i = id.x;
    if (i >= s.count) { return; }
    let me = letters[i];
    if (me.mass.x == 0.0) { return; }
    let circles = u32(me.mass.z);
    var pose = poses[i];
    var v = speeds[i].xyz;
    let kick = max(me.going.w, 0.0);
    // Slower than this it only rests: its own weight brought it here within the step.
    let calm = 2.0 * kick + 1.0;
    lay(i, me.at);
    if (s.bounce > 0.0 && s.keys > 0u && me.old.w > 0.5) {
        var sum = vec3f(0.0);
        var met = 0.0;
        let cell = home_cell(i);
        var looked = 0u;
        for (var k = 0; k < 9; k++) {
            let key = cell_key(cell + vec2i(k % 3 - 1, k / 3 - 1));
            let first = cells[key];
            let end = cells[key + CELLS];
            if (end <= first) { continue; }
            let every = (end - first + MOST_IN_CELL - 1u) / MOST_IN_CELL;
            for (var n = first + i % every; n < end && looked < MOST_NEAR; n += every) {
                let j = keys[n] & 0xffffu;
                if (j == i) { continue; }
                let it = letters[j];
                let between = me.at.xy - it.at.xy;
                let room = me.at.w + it.at.w;
                if (dot(between, between) >= room * room) { continue; }
                looked++;
                let close = those_near(it.at.xy, it.at.w, circles);
                if (close == 0u) { continue; }
                let t = turn_of(it.at.z);
                var p = vec2f(0.0);
                var away = vec2f(0.0);
                var weight = 0.0;
                for (var b = 0u; b < u32(it.mass.z); b++) {
                    let c = circle_of(j, b);
                    let there = it.at.xy + by(t, c.xy);
                    let near_me = there - me.at.xy;
                    if (dot(near_me, near_me) >= (me.at.w + c.z) * (me.at.w + c.z)) { continue; }
                    for (var left = close; left != 0u; left &= left - 1u) {
                        let a = firstTrailingBit(left);
                        let gap = mine[a].xy - there;
                        let both = mine[a].z + c.z;
                        if (dot(gap, gap) >= both * both) { continue; }
                        let deep = both - length(gap);
                        let out = way_out(gap, min(mine[a].z, c.z), deep, between, i, j);
                        p += (there + gap * ((c.z - deep * 0.5) / max(length(gap), 1e-6))) * deep;
                        away += out * deep;
                        weight += deep;
                    }
                }
                if (weight <= 0.0 || length(away) < 1e-6) { continue; }
                p /= weight;
                let r = p - it.at.xy;
                let n_out = normalize(away);
                let c = cross2(r, n_out);
                sum += rebound(v, me, p, n_out, speed_at(it.going.xyz, r), speed_at(speeds[j].xyz, r),
                               it.mass.x + c * c * it.mass.y, calm + 2.0 * max(it.going.w, 0.0));
                met += 1.0;
            }
        }
        if (met > 0.0) {
            v += sum / met;
            v = vec3f(no_faster(v.xy, pose.w), v.z);
        }
    }
    var carried = false;
    if (rock.now.x > 0.5) {
        var p = vec2f(0.0);
        var away = vec2f(0.0);
        var weight = 0.0;
        for (var a = 0u; a < circles; a++) {
            let hit = rock_hit(mine[a]);
            if (hit.z <= 0.0) { continue; }
            p += (mine[a].xy - hit.xy * mine[a].z) * hit.z;
            away += hit.xy * hit.z;
            weight += hit.z;
        }
        if (weight > 0.0 && length(away) > 1e-6) {
            p /= weight;
            let its = rock_move(p) * rock.now.z / s.dt;
            carried = dot(its, its) > 1e-4;
            v += rebound(v, me, p, normalize(away), its, its, 0.0, calm);
        }
    }
    for (var side = 0; side < 3; side++) {
        var n = vec2f(0.0, -1.0);
        var at = -s.floor_at;
        var on = me.old.y <= s.floor_at;
        if (side == 1) { n = vec2f(1.0, 0.0); at = s.left; on = me.old.x >= s.left; }
        if (side == 2) { n = vec2f(-1.0, 0.0); at = -s.right; on = me.old.x <= s.right; }
        if (!on) { continue; }
        var p = vec2f(0.0);
        var weight = 0.0;
        for (var a = 0u; a < circles; a++) {
            let deep = max(at + mine[a].z - dot(mine[a].xy, n), 0.0);
            p += (mine[a].xy - n * mine[a].z) * deep;
            weight += deep;
        }
        if (weight > 0.0) { v += rebound(v, me, p / weight, n, vec2f(0.0), vec2f(0.0), 0.0, calm); }
    }
    // One that others hold comes to rest (see REST).
    let held = any(pose.xyz != me.at.xyz);
    let went = distance(pose.xy, me.old.xy) + me.at.w * abs(pose.z - me.old.z);
    if (held && !carried) {
        let quick = clamp(went / (kick * s.dt * REST + 1e-9), 0.0, 1.0);
        let keep = mix(HOLD, 1.0, quick);
        pose = vec4f(mix(me.old.xyz, pose.xyz, keep), pose.w);
        v *= keep;
    }
    if (held && !carried && went < STILL * kick * s.dt && length(v.xy) < calm) {
        pose = vec4f(me.old.xyz, pose.w);
        v = vec3f(0.0);
    }
    // A number that is none starts the letter again.
    if (!(dot(pose.xyz, pose.xyz) + dot(v, v) < 1e14)) { kept[i * 8u].w = 0.0; return; }
    if (all(pose.xyz == me.at.xyz) && all(v == me.going.xyz)) { return; }
    let middle = turned(covers[i * COVER].xy * me.scale.xy, pose.z);
    kept[i * 8u] = vec4f(pose.xy - middle, kept[i * 8u].zw);
    kept[i * 8u + 1u] = vec4f(speed_at(v, -middle), kept[i * 8u + 1u].zw);
    kept[i * 8u + 2u].z = pose.z;
    kept[i * 8u + 3u].z = v.z;
}
