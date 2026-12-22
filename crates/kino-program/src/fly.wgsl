//@ fields
    // what `fly` keeps of it: scene units a second, radians a second, seconds since it started,
    // four numbers of the program's own
    vel: vec3f,
    spin: vec3f,
    age: f32,
    mem: vec4f,
    // 1 bumps into other solid dots, 0 passes through them
    solid: f32,
//@ still
fn k_start(i: u32) -> Dot { return k_rest(i); }
//@ kept
// Mirrored by `KEPT_BYTES` in kino-render-gpu's dots.rs and read by its dots_passes.wgsl.
struct KKept {
    pos: vec3f,
    age: f32,
    vel: vec3f,
    size: f32,
    turn: vec3f,
    fade: f32,
    spin: vec3f,
    round: f32,
    color: vec4f,
    mem: vec4f,
    stretch: vec2f,
    image: f32,
    shot: f32,
    home: vec2f,
    // how much `fly` changed its speed; below 0 when there is nothing to bump into
    kick: f32,
    solid: f32,
}
@group(2) @binding(0) var<storage, read> k_kept: array<KKept>;
var<private> dt: f32;
fn k_recall(i: u32) -> Dot {
    var k = KKept();
    // A letter typed since the last step has no place yet.
    if (i < arrayLength(&k_kept)) { k = k_kept[i]; }
    var d = k_who(i);
    d.home = k.home;
    d.color = k.color;
    d.pos = k.pos;
    d.size = k.size;
    d.stretch = k.stretch;
    d.turn = k.turn;
    d.round = k.round;
    d.image = k.image;
    d.fade = k.fade;
    d.shot = k.shot;
    d.vel = k.vel;
    d.spin = k.spin;
    d.age = k.age;
    d.mem = k.mem;
    d.solid = k.solid;
    return d;
}
fn k_start(i: u32) -> Dot {
    var d = k_recall(i);
    // Lost to a number that is none: it starts again on the next step.
    if (!(d.age > 0.0)) { d.fade = 0.0; }
    d.pos += d.vel * k_slip; //+shutter
    d.turn += d.spin * k_slip; //+shutter
    return d;
}
//@ tick
@group(2) @binding(1) var<storage, read_write> k_next: array<KKept>;
fn k_begins(i: u32) -> Dot {
    var d = k_rest(i);
    d.solid = 1.0;
    return d;
}
@compute @workgroup_size(64)
fn cs_fly(@builtin(global_invocation_id) id: vec3u) {
    let i = id.x;
    if (i >= arrayLength(&k_next)) { return; }
    var out = KKept();
    if (i >= u32(k_u.shape.w)) { k_next[i] = out; return; }
    k_begin();
    var d = k_recall(i);
    var new_here = !(d.age > 0.0);
    if (new_here) {
        d = k_begins(i);
        d.mem = select(vec4f(0.0), k_kept[i].mem, k_kept[i].age > 0.0);
    }
    var was_going = d.vel;
    for (var go = 0; go < 2; go++) {
        let before = d;
        d = fly(d);
        // A new color shows in place of the piece of the picture.
        if (d.image == before.image && any(d.color != before.color)) { d.image = 0.0; }
        if (new_here || d.age > 0.0) { break; }
        // It asked to start again, which it does at once.
        let mem = d.mem;
        d = k_begins(i);
        d.mem = mem;
        was_going = vec3f(0.0);
        new_here = true;
    }
    d.pos += d.vel * dt;
    d.turn += d.spin * dt;
    d.age = max(d.age, 0.0) + dt;
    let sane = dot(d.pos, d.pos) + dot(d.vel, d.vel) < 1e14 && dot(d.turn, d.turn) + dot(d.spin, d.spin) < 1e14
        && abs(d.size) + abs(d.stretch.x) + abs(d.stretch.y) < 1e7 && d.age < 1e7;
    if (!sane) { k_next[i] = out; return; }
    out.pos = d.pos;
    out.age = d.age;
    out.vel = d.vel;
    out.size = d.size;
    out.turn = d.turn;
    out.fade = d.fade;
    out.spin = d.spin;
    out.round = d.round;
    out.color = d.color;
    out.mem = d.mem;
    out.stretch = d.stretch;
    out.image = d.image;
    out.shot = d.shot;
    out.home = d.home;
    out.kick = select(length(d.vel - was_going), 0.0, new_here);
    if (!(d.fade > 0.002) || k_absent(i)) { out.kick = -1.0; }
    out.solid = d.solid;
    k_next[i] = out;
}
//@ tick_tiles
fn k_absent(i: u32) -> bool { return false; }
//@ tick_letters
fn k_absent(i: u32) -> bool { return k_units[i].who.w < 0.5; }
//@ crowd_seen
struct Crowd {
    // how many others are within the radius
    count: f32,
    // the mean of where they are and where they go; the dot's own when there are none
    pos: vec3f,
    vel: vec3f,
    // away from them, stronger from the closer ones: about 1 for one that touches
    push: vec3f,
}
//@ crowd
struct KNear {
    pos: vec3f,
    who: u32,
    vel: vec3f,
    // 0 for one that cannot be seen
    here: f32,
}
// the dots as they were before this step, in order of their cells, and where each cell starts, ends
@group(2) @binding(2) var<storage, read> k_near: array<KNear>;
@group(2) @binding(3) var<storage, read> k_cells: array<u32>;
fn crowd(d: Dot, radius: f32) -> Crowd {
    var out = Crowd(0.0, d.pos, d.vel, vec3f(0.0));
    let side = k_u.past.x;
    // Ten cells reach 0.15 of the scene's long side.
    let r = clamp(radius, 0.0, side * 10.0);
    if (!(r > 0.0) || !(dot(d.pos, d.pos) < 1e14)) { return out; }
    let low = vec2i(floor((d.pos.xy - r) / side));
    let high = vec2i(floor((d.pos.xy + r) / side));
    let cells = (high.x - low.x + 1) * (high.y - low.y + 1);
    let most = max(4u, 1200u / u32(cells));
    let me = u32(d.index);
    var pos = vec3f(0.0);
    var vel = vec3f(0.0);
    for (var y = low.y; y <= high.y; y++) {
        for (var x = low.x; x <= high.x; x++) {
            let cell_at = (u32(y & 127) << 9u) | u32(x & 511);
            let first = k_cells[cell_at];
            let end = k_cells[cell_at + 65536u];
            if (end <= first) { continue; }
            // Of a packed cell only every so many are looked at, and each counts for the rest.
            let every = (end - first + most - 1u) / most;
            for (var n = first + me % every; n < end; n += every) {
                let o = k_near[n];
                if (o.who == me || o.here < 0.5) { continue; }
                let gap = d.pos - o.pos;
                let far = length(gap);
                if (far >= r) { continue; }
                var away = gap / max(far, 1e-3);
                if (far < 1e-3) {
                    let a = k_hash1(f32(min(me, o.who)) + f32(max(me, o.who)) * 0.37) * 6.2831853;
                    away = vec3f(cos(a), sin(a), 0.0) * select(-1.0, 1.0, me < o.who);
                }
                let w = f32(every);
                out.count += w;
                pos += (o.pos - d.pos) * w;
                vel += o.vel * w;
                out.push += away * (1.0 - far / r) * w;
            }
        }
    }
    if (out.count > 0.0) {
        out.pos = d.pos + pos / out.count;
        out.vel = vel / out.count;
    }
    return out;
}
