# A real 3D object inside your program: `//! model`

Read [programs](programs.md) first. A scanned statue, a skull, a shell or a car is a thing your code can
light in a [drawn place](drawn-places.md), melt into letters, slice, erode, grow, or burst into dots that
become something else. Use it to say something about the subject. A turning model says nothing.

1. `library {"topic":"footage","kind":"model","search":"marble bust"}` finds free ones, `project import` brings one, or
   your own `.glb`, `.stl` or `.obj` (64 MB at most, everything in the one file).
2. Name it in the code with `//! model bust` (4 a program), and say which file that is with `models`:

```json
{"op":"add_animation","layer":"dunes","effect":"program","name":"uncovered","start":0,"duration":3,
 "code":"<WGSL below>","models":{"bust":"<media name, code or src>"},"from":{"sand":1},"params":{"sand":0},"easing":"ease-in-out"}
```

`models` works the same in `update_animation` (null takes one out), in the `programs` of
`look {mode:"variants"}`, in `transition {name:"program"}`, in the `transition` and `transitions[]` of `add_sequence`, and in a beat's `program` in `compose`.

Three thousand years in three seconds: the wind takes the dune away and a face is under it.

```wgsl
//! model bust
//! sun -0.8 -0.55 -0.35 #ffcf94
//! shadow 1 0.06
//! far 9000
//! haze 6500
//! param sand 0..1 = 0
fn her(p: vec3f) -> vec3f {
  let q = p - vec3f(820.0, 505.0, 700.0);
  let side = rot(-0.5) * q.xz;
  return vec3f(side.x, q.y, side.y);
}
fn solid(p: vec3f) -> f32 {
  let away = length(p.xz - vec2f(820.0, 700.0));
  let ripples = 4.0 * sin(p.z * 0.09 + p.x * 0.02 + 5.0 * noise(p.xz * 0.006) + time);
  let hills = noise(p.xz * 0.0011 + 3.0) * 210.0 * smoothstep(200.0, 900.0, away) + ripples;
  let ground = 700.0 - hills - sand * 620.0 * smoothstep(1100.0, 0.0, away) - p.y;
  return smin(ground * 0.6, bust_solid(her(p), 760.0), 18.0);
}
fn skin(p: vec3f, n: vec3f) -> vec4f {
  let on_her = smoothstep(14.0, 2.0, bust_solid(her(p), 760.0));
  let grain = mix(vec3f(0.93, 0.70, 0.45), vec3f(0.80, 0.52, 0.30), fbm(p.xz * 0.006));
  return vec4f(mix(grain, bust_color(her(p), 760.0) * vec3f(0.9, 0.68, 0.5), on_her), 0.0);
}
fn sky(dir: vec3f) -> vec4f {
  return vec4f(mix(vec3f(0.98, 0.76, 0.52), vec3f(0.20, 0.33, 0.47), smoothstep(-0.02, 0.55, -dir.y)), 1.0);
}
```

## What the code gets

For `//! model bust`. `tall` is its height in scene pixels; it stands upright around 0, facing the viewer.
Move it by taking its place away, turn it by turning `p`: `rot(angle) * p.xz`.

- `bust_solid(p, tall)`: how far `p` is from it in scene pixels, below 0 inside. True far away too, so it goes
  straight into `solid`, `min`, `max` and `smin`.
- `bust_color(p, tall)`: its own color at the nearest surface (textures and colors of the file; light gray
  when it has none). `bust_half(tall)`: half its box, to fit letters or a floor to it.
- `bust_spot(k, tall)`: a place on its surface for `k` 0..1. All of them together cover it evenly, so
  `bust_spot(d.id, 600.0)` in `scatter` or `fly` builds it from dots, and `mix` of two models' spots turns one into
  the other. `bust_spot_color(k)` and `bust_spot_normal(k)`: its color there and the way it faces.
- `z` grows away from the viewer in `solid`, `skin`, `look`, `paint` and `step`, as in a drawn place. In a program with `scatter`,
  `fly` or `bend` it grows toward the viewer, as `d.pos` does. Nothing to turn over in either.

## Things to do with it

- Slice: `max(bust_solid(p, 700.0), p.y - cut)`. Hollow: `abs(bust_solid(p, 700.0)) - 6.0`.
- Erode: `bust_solid(p, 700.0) + wear * 90.0 * noise3(p * 0.02)`. Grow: `bust_solid(p, 700.0) - size * noise3(p * 0.03)`.
- Melt into letters: `mix(letters(p, 170.0), bust_solid(q, 640.0), t)`. One `t` for everything looks like a lump
  halfway: let `t` change along `p.y`, so her shoulders are already letters while her face is still hers.
- Mixed, eroded and grown shapes are nearer than they say: multiply by 0.6 ([drawn-places](drawn-places.md)).
- Burst: `mix(bust_spot(d.id, 560.0), skull_spot(d.id, 540.0), t) + bust_spot_normal(d.id) * 120.0 * sin(t * PI)`, with
  `t` starting later lower down. 60,000 dots of size 4 to 5 close up a figure 550 px tall; `d.image = 0.0` shows `d.color`.

## What to know

- The first picture with a new file takes 1 to 4 s for half a million triangles; the result is kept. After that a
  model costs what any other shape in `solid` costs.
- Detail finer than 1/220 of the longest side is rounded off: for a close-up of an eye, give a file of the face only.
- Scans with holes work: a hole is closed with a thin skin. A model lying down is fixed in the code by turning `p`.
- A missing or damaged file is a `program_error` with the reason in `check`.
