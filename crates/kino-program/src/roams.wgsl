// How a program reads a picture that goes on past the canvas, in place of the three functions of the
// same names in prelude.wgsl.
// Picture `n` (0 this layer's, then each input's, 9 the leaving shot's, -1 none of them) is `t` on
// the canvas and goes on in `k_around` past it.
fn k_goes_on(n: i32) -> bool {
    if (n < 0) { return false; }
    return k_u.times[n].w > 0.5;
}
fn k_out(c: vec2f) -> vec2f { return 0.5 + (c - 0.5) * k_u.reach.zw; }
fn k_there(n: i32, c: vec2f) -> f32 {
    if (k_goes_on(n)) { return k_inside(k_out(c)); }
    return k_inside(c);
}
// The nearest place where picture `n` was drawn.
fn k_held(n: i32, c: vec2f) -> vec2f {
    var far = vec2f(0.5);
    if (k_goes_on(n)) { far = 0.49999 / k_u.reach.zw; }
    return clamp(c, 0.5 - far, 0.5 + far);
}
fn k_tap(n: i32, t: texture_2d<f32>, c: vec2f, lod: f32) -> vec4f {
    if (k_goes_on(n) && k_inside(c) < 0.5) {
        let i = i32(k_u.times[n].w) - 1;
        let at = k_out(c);
        if (lod < 0.5) { return textureSampleLevel(k_around, k_samp, at, i, 0.0) * k_inside(at); }
        // It has no smaller copies, so a small one is an average of places.
        let wide = exp2(lod) * k_u.res.zw * k_u.reach.zw;
        var sum = vec4f(0.0);
        for (var j = 0; j < 16; j++) {
            let p = at + ((vec2f(f32(j % 4), f32(j / 4)) + 0.5) / 4.0 - 0.5) * wide;
            sum += textureSampleLevel(k_around, k_samp, p, i, 0.0) * k_inside(p);
        }
        return sum / 16.0;
    }
    return textureSampleLevel(t, k_samp, c, lod);
}
