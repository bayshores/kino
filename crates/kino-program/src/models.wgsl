// The 3D objects a program reads (`//! model bust`), one behind the other along z in two volumes.
// Everything is in heights of the model, around its middle, x right, y down, z away from the viewer.
// how far each cell is from the surface, below 0 inside
@group(0) @binding(23) var k_model_far: texture_3d<f32>;
// the color of the surface nearest to each cell
@group(0) @binding(24) var k_model_tint: texture_3d<f32>;
// three rows a model: its cells and where they begin along z; half its box and the side of a cell;
// the row its places begin at, how many there are, 1 when it has colors of its own. Then its places,
// two rows each: where, and the way it faces with its color in the last number
@group(0) @binding(25) var<storage, read> k_model_rows: array<vec4f>;

fn k_model_far_at(c: vec3f, one: vec3f) -> f32 { return textureSampleLevel(k_model_far, k_samp, c * one, 0.0).x; }
// The same through a cubic curve (eight readings), so a surface that comes close stays round
// instead of showing its cells.
fn k_model_round(c: vec3f, one: vec3f) -> f32 {
    let x = c - 0.5;
    let i = floor(x);
    let f = x - i;
    let g = 1.0 - f;
    let w0 = g * g * g / 6.0;
    let w1 = (4.0 - 6.0 * f * f + 3.0 * f * f * f) / 6.0;
    let w3 = f * f * f / 6.0;
    let low = w0 + w1;
    let a = i - 0.5 + w1 / low;
    let b = i + 1.5 + w3 / (1.0 - low);
    let front = mix(
        mix(k_model_far_at(vec3f(b.x, b.y, a.z), one), k_model_far_at(vec3f(a.x, b.y, a.z), one), low.x),
        mix(k_model_far_at(vec3f(b.x, a.y, a.z), one), k_model_far_at(vec3f(a.x, a.y, a.z), one), low.x), low.y);
    let back = mix(
        mix(k_model_far_at(vec3f(b.x, b.y, b.z), one), k_model_far_at(vec3f(a.x, b.y, b.z), one), low.x),
        mix(k_model_far_at(vec3f(b.x, a.y, b.z), one), k_model_far_at(vec3f(a.x, a.y, b.z), one), low.x), low.y);
    return mix(back, front, low.z);
}
fn k_model_solid(n: i32, p: vec3f, tall: f32) -> f32 {
    let large = max(tall, 1e-3);
    let q = vec3f(p.xy, p.z * K_MODEL_WAY) / large;
    let cells = k_model_rows[n * 3];
    let side = k_model_rows[n * 3 + 1].w;
    let one = 1.0 / vec3f(textureDimensions(k_model_far));
    let c = q / side + cells.xyz * 0.5;
    let held = clamp(c, vec3f(0.5), cells.xyz - 0.5);
    let at = held + vec3f(0.0, 0.0, cells.w);
    let near = k_model_far_at(at, one);
    let out = (c - held) * side;
    let past = dot(out, out);
    // Outside its cells nothing is nearer than this, so a ray never steps through it.
    if (past > 0.0) { return sqrt(past + near * near) * large; }
    let far = abs(near) / side;
    if (far > 2.5) { return near * large; }
    return mix(k_model_round(at, one), near, smoothstep(1.5, 2.5, far)) * large;
}
fn k_model_color(n: i32, p: vec3f, tall: f32) -> vec3f {
    if (k_model_rows[n * 3 + 2].z < 0.5) { return vec3f(0.8); }
    let q = vec3f(p.xy, p.z * K_MODEL_WAY) / max(tall, 1e-3);
    let cells = k_model_rows[n * 3];
    let c = clamp(q / k_model_rows[n * 3 + 1].w + cells.xyz * 0.5, vec3f(0.5), cells.xyz - 0.5);
    let one = 1.0 / vec3f(textureDimensions(k_model_tint));
    return textureSampleLevel(k_model_tint, k_samp, (c + vec3f(0.0, 0.0, cells.w)) * one, 0.0).rgb;
}
fn k_model_half(n: i32, tall: f32) -> vec3f { return k_model_rows[n * 3 + 1].xyz * tall; }
// The two rows of place `k`: 0 is the first, 1 the last.
fn k_model_place(n: i32, k: f32, row: i32) -> vec4f {
    let about = k_model_rows[n * 3 + 2];
    let at = min(floor(clamp(k, 0.0, 1.0) * about.y), about.y - 1.0);
    return k_model_rows[i32(about.x) + i32(at) * 2 + row];
}
fn k_model_spot(n: i32, k: f32, tall: f32) -> vec3f {
    let p = k_model_place(n, k, 0).xyz * tall;
    return vec3f(p.xy, p.z * K_MODEL_WAY);
}
fn k_model_spot_normal(n: i32, k: f32) -> vec3f {
    let v = k_model_place(n, k, 1).xyz;
    return vec3f(v.xy, v.z * K_MODEL_WAY);
}
fn k_model_spot_color(n: i32, k: f32) -> vec3f { return unpack4x8unorm(bitcast<u32>(k_model_place(n, k, 1).w)).rgb; }
