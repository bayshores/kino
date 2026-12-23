# A place you draw as a solid thing: `fn solid`

Read [programs](programs.md) first. One program makes a whole place with real depth: a canyon, a
flooded hall, a paper city, letters as tall as houses. The scene's `camera` layer flies through it,
and other layers stand in it: hidden behind its walls, in its shade, haze and light. For flat floors
and walls with pictures on them, or a place in one line per side, use [places](places.md).

## Order of work

1. `add_layer` a `camera` for the shot, and a rectangle the size of the scene for the place. Without
   a camera the place is seen from straight in front, its middle in the middle of the scene.
2. Put the program on the rectangle: `add_animation {layer:"hall", effect:"program", duration:3, code}`.
   Use a text layer instead when the word itself is part of the place (`letters`).
3. `stand {layer:"runner", on:"hall", at:[960, 400], tall:500}` puts a cut-out, word or shape on the
   ground, at its height there. Any layer with a `z` is in the place too. `flat:true` keeps a title out.
4. Animate the camera ([places](places.md) says where it is and how it turns), then look at every 0.25 s.

```wgsl
//! sun -0.35 -1 0.3 #ffd2a0
//! shadow 1 0.1
//! far 7000
//! haze 5000
fn vault(across: f32, y: f32) -> f32 { return length(vec2f(across, min(y - 420.0, 0.0))) - 390.0; }
fn solid(p: vec3f) -> f32 {
  let q = every(p, vec3f(900.0, 0.0, 900.0));
  // Rock with two sets of tunnels cut through it, and a hole in every ceiling.
  let rock = -min(vault(q.x, p.y), vault(q.z, p.y));
  let roofed = max(max(rock, 230.0 - length(q.xz)), -60.0 - p.y);
  return min(roofed * 0.8, 900.0 + 1.5 * sin(p.x * 0.05 + time * 2.0) * sin(p.z * 0.04 + time) - p.y);
}
fn skin(p: vec3f, n: vec3f) -> vec4f {
  if (900.0 - p.y < 3.0) { return vec4f(0.04, 0.12, 0.13, 0.85); }
  let course = smoothstep(0.03, 0.06, abs(fract(p.y / 60.0) - 0.5));
  return vec4f(mix(vec3f(0.55, 0.42, 0.34), vec3f(0.80, 0.66, 0.52), noise(p.xy * 0.02 + p.z * 0.02)) * mix(0.55, 1.0, course), 0.0);
}
fn sky(dir: vec3f) -> vec4f { return vec4f(mix(vec3f(0.07, 0.16, 0.19), vec3f(0.62, 0.80, 0.86), smoothstep(0.1, 0.9, -dir.y)), 1.0); }
fn air(p: vec3f) -> vec4f { return vec4f(1.0, 0.86, 0.66, 0.05 * sunlit(p)); }
```

## What you write

- `fn solid(p: vec3f) -> f32`, the only one needed: how far `p` is from the nearest solid thing, below 0
  inside it. `p` is in scene pixels: x right, y down (the ground is `900.0 - p.y`), z away from the viewer.
- `fn skin(p, n) -> vec4f`: the color there (`n`: which way it looks), alpha 0..1 is how much it mirrors.
  To know which thing `p` is on, ask the same shapes again and take the one nearest to 0.
- `fn sky(dir) -> vec4f`: what lies behind everything, and the light from above. Alpha 0 (or no `sky`)
  shows the layers under this one. `dir.y` below 0 looks up.
- `fn air(p) -> vec4f`: something thin in the way, alpha per 100 px: dust, fog in a valley.
  `0.05 * sunlit(p)` makes beams of sun.
- `fn sun() -> vec3f`: moves the sun. `//! sun x y z #color` points toward it (y below 0: above).
- `fn look(s: Spot) -> vec4f`: your own way to draw what the eye meets, instead of sunlight. It has
  `pos normal dir far color shine sun facing open sky mirror`. `daylight(s)` is the usual look.

Everything else of a program works: `param`, inputs, `pulse`, `state(uv)` of its own `step`, data lists.

## Shapes

`ball(p, r)` · `block(p, half, round)` · `post(p, r, half_tall)` · `ring(p, wide, r)` · `rod(p, a, b, r)` ·
`letters(p, deep)`: the layer's own ink as a solid. Move one by taking its place away: `ball(p - vec3f(960.0, 500.0, 300.0), 90.0)`.

- `min(a, b)` is both, `max(a, b)` what they share, `max(a, -b)` cuts b out of a, `smin(a, b, 40.0)` melts them together.
- Any other layer as a solid: for `//! input mark` it is `mark_solid(p, wide, deep)`, around 0, its box `wide` across. A
  word that melts into a logo, a figure or a real shape: `mix(letters(p, 90.0), mark_solid(p - vec3f(960.0, 540.0, 0.0), 700.0, 90.0), t)`.
- A scanned statue, a skull or a car from a .glb file is one more solid, `bust_solid(p, 700.0)`: [models](models.md).
- `every(p, vec3f(900.0, 0.0, 900.0))` repeats a thing for ever; `cell_of(p, gap)` numbers the cells, so
  `hash(id.xz)` makes each different. Keep each thing smaller than its cell.
- A shortcut that skips a costly thing far away has to know every side of it: `max(length(p.xz) - 170.0, -272.0 - p.y)`
  for one 170 wide and 272 tall. `length(p.xz) - 170.0` alone says 0 above it too, and the shadow there swirls.
- Hills, waves, bark: add `noise3(p * 0.01) * 30.0` or `sin` to the distance. Turn a part of `p` with `rot(angle) * p.xz`.
- A thing that is bent, stretched or bumpy is nearer than it says. Torn edges and holes in that thing mean the
  steps are too long: multiply its own distance by 0.6. `//! stride 0.6` (0.1 to 1, 0.9 when not given) does it
  to everything, but a ray has 260 steps: short ones may be used up before a far thing, and kino then goes on in long
  steps that miss thin things. `check` says when that shows; raise `stride` to 1 or shorten `//! far` then.

## Light, distance and drawing styles

- `//! shadow 1 0.1` (how dark, how soft) · `//! far 7000` (how far the eye sees) · `//! haze 4000` (things
  fade into `sky` over this distance).
- `sunlit(p)`: how much sun gets there. `sees(a, b)`: whether anything stands between two places, for a
  lamp of your own. `to_sun()`: the way to the sun.
- `outline(5.0)` in `look`: 1 on edges and creases, for ink lines. A paper city, dots for shade:

```wgsl
//! sun 0.8 -0.6 -0.4
//! shadow 1 0.02
//! far 9000
fn solid(p: vec3f) -> f32 {
  let gap = vec3f(420.0, 0.0, 520.0);
  let id = cell_of(p, gap);
  let q = every(p, gap);
  let tall = 120.0 + 480.0 * hash(id.xz + 7.0);
  let house = block(q - vec3f(0.0, 900.0 - tall, 0.0), vec3f(120.0, tall, 140.0), 2.0);
  let notch = block(vec3f(abs(q.x) - 60.0, (fract(p.y / 90.0) - 0.5) * 90.0, q.z + 140.0), vec3f(24.0, 28.0, 16.0), 0.0);
  return min(900.0 - p.y, max(house, -notch));
}
fn skin(p: vec3f, n: vec3f) -> vec4f { return vec4f(0.95, 0.92, 0.84, 0.0); }
fn sky(dir: vec3f) -> vec4f { return vec4f(0.93, 0.42, 0.25, 1.0); }
fn look(s: Spot) -> vec4f {
  let paper = vec3f(0.95, 0.92, 0.84);
  let night = vec3f(0.10, 0.12, 0.26);
  let dots = smoothstep(0.42, 0.5, length(fract(rot(0.6) * s.pos.xy / 14.0) - 0.5));
  let shade = mix(night, vec3f(0.36, 0.42, 0.72), dots);
  let c = mix(shade, paper, step(0.35, s.sun));
  return vec4f(mix(c, night, outline(5.0)), 1.0);
}
```

## What to know

- The camera may pass through a wall: it sees what is behind it. An animated `x` or `z` of a standing
  figure does not follow hills: give its `y` too.
- The camera's lens blurs the place by distance, together with the layers in it: `focus_on` a layer, or a
  point with `at`. Near things out of focus make a place look large and close. `fly_to` with `eye`, `via` and
  `look` flies through it, and `shoot` cuts between the spots `look {mode:"variants", cameras:true, t}` finds
  ([places](places.md)).
- `//! shutter 0.5` blurs what moves inside the place. A final render blurs the camera's own move.
- A 1920x1080 frame takes 15 to 100 ms. Cost grows with how much `solid` works out: test a cheap shape
  around a rich one first, and keep `noise3` calls few. `check` names a place that is too slow.
