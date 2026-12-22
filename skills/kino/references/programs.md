# GPU programs: write the effect yourself

`effect:"program"` runs WGSL you write on a layer's real pixels: text, footage, shapes, a group or a
script layer. Use it whenever the idea is a thing the catalog does not have. Write what the
picture does in this film; do not start from a named effect.

```json
{"op":"add_animation","layer":"title","effect":"program","name":"ink bleed","start":0,
 "code":"<WGSL>","params":{"heat":2},"inputs":{"clip":"L3"}}
```

- `update_animation {animation, properties:{params:{heat:4}}}` changes a setting; `code` swaps the
  program and keeps the settings it still declares. A mistake is refused with its line.
- `from:{heat:0}` with `params:{heat:4}`, `duration` and `easing` moves a setting over time.
- Look at it (`look {mode:"frames"}` over its span) before building on it. Two effects stack in order.

## Four forms (the functions you define pick the form)

- `fn paint(uv: vec2f) -> vec4f`: the color at a point. uv is 0..1 over the layer's box, y down.
  Colors are plain RGBA (not premultiplied). `//! spill` lets it draw outside the box.
- `fn step(uv: vec2f) -> vec4f`: a picture that remembers. It runs 60 times a second; `was(uv)` is
  what it returned last time, and the result is the new state. `paint` shows it with `state(uv)`.
  Fluids, growth, erosion, trails, reaction-diffusion, heat. Values may leave 0..1. `step2` adds a
  second state (`was2`, `state2`), such as a velocity. The state stays on the canvas when the layer moves.
- `fn scatter(d: Dot) -> Dot`: the layer broken into dots in 3D. `//! dots 40000` even tiles, or
  `//! dots 40000 ink` only where it is solid. Returned unchanged, they rebuild the layer exactly.
- `fn bend(uv: vec2f) -> vec3f`: the layer as a 3D surface: give each point's place. `flat_at(uv)`
  is at rest. `//! grid 200` detail, `//! copies 7` draws it again with `copy` 0..6. An added
  `paint` colors it, with `normal`, `place` and `front`.

A Dot has: `home` (uv), `index`, `id` 0..1, `pick` (3 random numbers), `color`, `pos` (scene units
from the layer's middle, z toward the viewer), `size`, `stretch`, `turn` (radians), `round`
(0 square, 1 round, 2 glow), `image` (1 its piece of the picture, 0 its flat color), `fade`.

## Header lines

`//! param heat 0..4 = 2` · `//! param ink color = #e23b1e` · `//! input clip` (another layer) ·
`//! rate 60` · `//! steps 4` (runs per tick) · `//! scale 0.5` (state size against the scene) ·
`//! history 24 every 0.04` (for `before`) · `//! lens 1500` (camera distance: small is wide) ·
`//! blend add` · `//! keep layer` (the layer stays under its dots) · `//! spill`

## What it can read

- Given: `time` (seconds since its start), `progress` 0..1, `duration`, `frame`, `seed`, `size`
  (layer, scene units), `aspect`, `cell` (one pixel in uv), `copy`, `copies`.
- This layer: `layer(uv)`, `layer_mirror`, `layer_wrap`, `layer_hold`, `soft(uv, radius)` blurred,
  `edge(uv)` distance to its outline in scene units (negative inside), `depth(uv)` 0 near to 1 far
  (needs a depth map), `before(seconds, uv)` the layer as it was.
- Others: `behind(uv)` and `soft_behind(uv, r)` the picture under it; an input `clip` gives
  `clip(uv)` lined up on the canvas, `clip_fit(uv)` filling this box, `clip_spot(id)` a solid place in it.
- Math: `noise fbm curl cells hash hash2 hash3 noise3 fbm3`, `rot(a)`, `turn(v, angles)`,
  `palette hsv oklch lum over remap smin`, `ease_in ease_out ease_both spring`,
  `circle rect line` (distances), `lit(color, normal, light)`. A name you define replaces kino's.

## Transitions: the change from one shot to the next

The same program, reading two moving pictures. `from_shot(uv)` is the shot that leaves, `to_shot(uv)`
the one that arrives (`soft_from`, `soft_to` with a radius: blurred). uv covers the whole frame, and
both keep moving under it. Two layers, clips or recipes in one scene, or scenes in a sequence
(`transition` for every join, `transitions[]` one per join):

```json
{"op":"transition","name":"program","out":"clip1","in":"clip2","dur":0.8,"code":"<WGSL>","params":{"heat":2}}
{"op":"add_sequence","properties":{"name":"Film"},"scenes":["a","b"],"transition":{"type":"program","duration":0.8,"code":"<WGSL>"}}
```

- `at` is its middle in seconds (default: the cut). Clips play on through it, or hold their edge
  frame when the media ends; the answer says which. The same `id` again changes it.
- Nothing is forced: write it so `progress` 0 is the old shot and 1 the new one, or it jumps.
- All forms work. `scatter`: a dot shows shot `d.shot` (0 old, 1 new, between is a mix). `bend`:
  even `copy` numbers show the old shot, odd ones the new. Name a shot, use `d.shot`, or add the
  line `//! transition`. `layer(uv)` is the arriving shot, `behind(uv)` what lies under both.
- Read one shot to move the other: its bright parts, its motion, its shape decide where the cut opens.

The new shot soaks in through the bright parts of the old one:

```wgsl
//! steps 4
//! scale 0.5
fn step(uv: vec2f) -> vec4f {
  var wet = was(uv).r;
  for (var i = 0; i < 8; i++) {
    wet = max(wet, was(uv + vec2f(cos(f32(i) * 0.785), sin(f32(i) * 0.785)) * cell * 2.0).r);
  }
  let start = f32(frame < 1.5 && lum(from_shot(uv).rgb) > 0.85);
  let speed = 0.2 + lum(from_shot(uv).rgb) + 2.0 * progress * progress;
  return vec4f(max(mix(was(uv).r, wet, clamp(speed * noise(uv * 40.0), 0.0, 1.0)), start));
}
fn paint(uv: vec2f) -> vec4f {
  let wet = max(state(uv).r * smoothstep(0.0, 0.1, progress), smoothstep(0.85, 1.0, progress));
  return mix(from_shot(uv), to_shot(uv), smoothstep(0.25, 0.6, wet));
}
```

## Fragments

Glass that bends what is behind the letters:

```wgsl
fn paint(uv: vec2f) -> vec4f {
  let e = 6.0 / size;
  let n = vec2f(edge(uv + vec2f(e.x, 0.0)) - edge(uv - vec2f(e.x, 0.0)), edge(uv + vec2f(0.0, e.y)) - edge(uv - vec2f(0.0, e.y))) / 12.0;
  let rim = smoothstep(-40.0, 0.0, edge(uv));
  let push = n * rim * 60.0 / size;
  let c = vec3f(behind(uv - push).r, behind(uv - push * 1.15).g, behind(uv - push * 1.3).b);
  return vec4f(c + rim * rim * 0.25, layer(uv).a);
}
```

A word turning into another layer's shape, dot by dot (`inputs:{"next":"L4"}`):

```wgsl
//! input next
//! dots 30000 ink
fn scatter(d0: Dot) -> Dot {
  var d = d0;
  let t = ease_both(progress * 1.6 - d.pick.x * 0.6);
  let goal = vec3f((next_spot(d.id) - 0.5) * size, 0.0);
  let mid = vec3f(curl(d.home * 3.0 + time * 0.2) * 260.0, (d.pick.y - 0.5) * 900.0);
  d.pos = mix(d.pos, goal, t) + mid * sin(t * PI);
  return d;
}
```

Something that grows, read back as light and height:

```wgsl
//! spill
//! steps 6
//! param feed 0.02..0.06 = 0.037
fn step(uv: vec2f) -> vec4f {
  let s = was(uv);
  let x = vec2f(cell.x, 0.0);
  let y = vec2f(0.0, cell.y);
  let around = (was(uv + x) + was(uv - x) + was(uv + y) + was(uv - y)) * 0.25 - s;
  let a = 1.0 - s.x;
  let eat = a * s.y * s.y;
  let seeded = layer(uv).a * step(0.8, hash(floor(uv * size / 6.0))) * step(time, 0.05);
  return vec4f(s.x + 0.8 * around.x + eat - feed * s.x, clamp(s.y + 0.4 * around.y + eat - (feed + 0.06) * s.y + seeded, 0.0, 1.0), 0.0, 1.0);
}
fn paint(uv: vec2f) -> vec4f { return vec4f(vec3f(state(uv).y * 3.0), 1.0); }
```

## Getting past the obvious one

- Decide what the thing is made of (wax, tape, smoke, paper, wire, light, water) and what forces
  act on it. Code the forces; the look follows. Tie them to the story and the cut points.
- Read real pixels: color from the clip, motion from `before`, outline from `edge`. A program that
  ignores its layer looks pasted on.
- Combine forms: `step` drives a `bend`, dots take their targets from footage, `behind` through dots.
- Finish it: it needs a start, a peak on a cut or a hit, and an end. Text stays readable long enough.
- Cost: a full-frame `step` with many steps, 200,000+ dots and long loops are the slow ones.
