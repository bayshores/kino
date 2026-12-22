// Lens blur for a drawn place: what is not at the distance in focus spreads over a disc.
struct Lens {
    eye: vec4f,
    right: vec4f,
    down: vec4f,
    ahead: vec4f,
    // distance in focus, how much a point blurs that is out of focus by its own distance, the
    // nearest distance that counts, and the most blur, all in scene pixels
    lens: vec4f,
    // the canvas in pixels, pixels for one scene pixel, and a turn for the samples
    size: vec4f,
    // 1 when the pictures are in linear light already, and how many places each pixel looks at
    how: vec4f,
}
@group(0) @binding(0) var<uniform> u: Lens;
@group(0) @binding(1) var depth: texture_2d<f32>;
@group(0) @binding(2) var drawn: texture_2d<f32>;

const TURN: f32 = 2.3999632;

@vertex
fn vs_lens(@builtin(vertex_index) v: u32) -> @builtin(position) vec4f {
    return vec4f(f32((v << 1u) & 2u) * 2.0 - 1.0, 1.0 - f32(v & 2u) * 2.0, 0.0, 1.0);
}
// Light adds up in linear numbers, so a small bright spot becomes a disc and not a gray smudge.
fn light(c: vec4f) -> vec4f { return select(vec4f(c.rgb * c.rgb, c.a), c, u.how.x > 0.5); }
fn shown(c: vec4f) -> vec4f { return select(vec4f(sqrt(max(c.rgb, vec3f(0.0))), c.a), c, u.how.x > 0.5); }
// How far ahead of the eye a pixel's surface is, and the radius of its disc in canvas pixels.
fn place(at: vec2i) -> vec2f {
    let t = textureLoad(depth, at, 0).w;
    let q = (vec2f(at) + 0.5 - u.size.xy * 0.5) / u.size.z;
    let far = select(1e7, max(t * u.eye.w / length(vec3f(q, u.eye.w)), u.lens.z), t > 0.0);
    // A disc looks as soft as a Gaussian of half its radius, which is what flat layers get.
    return vec2f(far, 2.0 * min(abs(far - u.lens.x) / far * u.lens.y, u.lens.w) * u.size.z);
}
fn scatter(at: vec2f) -> f32 { return fract(52.9829189 * fract(dot(at, vec2f(0.06711056, 0.00583715))) + u.size.w); }

@fragment
fn fs_lens(@builtin(position) at: vec4f) -> @location(0) vec4f {
    let here = vec2i(at.xy);
    let last = vec2i(u.size.xy) - 1;
    let own = light(textureLoad(drawn, here, 0));
    let me = place(here);
    let most = 2.0 * u.lens.w * u.size.z;
    let looks = i32(u.how.y);
    let begin = scatter(at.xy) * 6.2831853;
    // How far out anything could reach this pixel.
    let first = looks * 3 / 8;
    var reach = me.y;
    for (var i = 0; i < first; i++) {
        let r = most * sqrt((f32(i) + 0.5) / f32(first));
        let a = f32(i) * TURN + begin;
        let one = place(clamp(here + vec2i(vec2f(cos(a), sin(a)) * r), vec2i(0), last));
        if (one.x < me.x || one.y <= me.y) { reach = max(reach, min(one.y, most)); }
    }
    if (reach < 0.75) { return shown(own); }
    let each = reach * reach / f32(looks);
    // What is about as far as this pixel or farther, averaged; and what is nearer, laid over it.
    var back = own * 0.5;
    var weight = 0.5;
    var past = vec4f(0.0);
    var past_near = 0.0;
    var past_all = 0.0;
    var front = vec4f(0.0);
    var cover = 0.0;
    for (var i = 0; i < looks; i++) {
        let r = reach * sqrt((f32(i) + 0.5) / f32(looks));
        let a = f32(i) * TURN + begin;
        let there = clamp(here + vec2i(round(vec2f(cos(a), sin(a)) * r)), vec2i(0), last);
        let c = light(textureLoad(drawn, there, 0));
        let its = place(there);
        let nearer = clamp((me.x - its.x) / (0.04 * me.x) - 0.5, 0.0, 1.0);
        // A blurred edge lets through what is behind it, also when that is in focus.
        let farther = clamp((its.x - me.x) / (0.04 * me.x) - 0.5, 0.0, 1.0);
        let behind = clamp(mix(min(its.y, me.y), me.y, farther) - r + 0.5, 0.0, 1.0) * (1.0 - nearer);
        back += c * behind * (1.0 - farther);
        weight += behind;
        // Nobody drew what is behind the edge: it is taken from close beside it.
        let beside = r / (min(its.y, 10.0 * u.size.z) + 1.5);
        let near = behind * farther / (1.0 + beside * beside);
        past += c * near;
        past_near += near;
        past_all += behind * farther;
        let ahead = clamp(its.y - r + 0.5, 0.0, 1.0) * nearer * each / max(its.y * its.y, each);
        front += c * ahead;
        cover += ahead;
    }
    if (past_near > 0.0) { back += past * (past_all / past_near); }
    let base = back / weight;
    if (cover <= 0.0) { return shown(base); }
    return shown(mix(base, front / cover, min(cover, 1.0)));
}
// The grain left by few samples, averaged away where the picture is blurred and only there.
@fragment
fn fs_calm(@builtin(position) at: vec4f) -> @location(0) vec4f {
    let here = vec2i(at.xy);
    let last = vec2i(u.size.xy) - 1;
    let own = light(textureLoad(drawn, here, 0));
    let wide = min(place(here).y * 0.22, 5.0);
    if (wide < 0.8) { return shown(own); }
    var sum = own;
    var weight = 1.0;
    for (var i = 0; i < 12; i++) {
        let r = wide * sqrt((f32(i) + 1.0) / 12.0);
        let a = f32(i) * TURN;
        let there = clamp(here + vec2i(round(vec2f(cos(a), sin(a)) * r)), vec2i(0), last);
        let w = clamp(place(there).y * 0.22 - r + 1.0, 0.0, 1.0);
        sum += light(textureLoad(drawn, there, 0)) * w;
        weight += w;
    }
    return shown(sum / weight);
}
