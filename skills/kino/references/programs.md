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
  On a text layer, `//! dots letters`, `words` or `lines` makes each one a dot (see below).
  `//! copies 40` runs it again for every `copy` 0..39: depth, echoes, walls.
- `fn bend(uv: vec2f) -> vec3f`: the layer as a 3D surface: give each point's place. `flat_at(uv)`
  is at rest. `//! grid 200` detail, `//! copies 7` draws it again with `copy` 0..6. An added
  `paint` colors it, with `normal`, `place` and `front`.

A Dot has: `home` (uv), `index`, `id` 0..1, `pick` (3 random numbers), `color`, `pos` (scene units
from the layer's middle, z toward the viewer), `size`, `stretch`, `turn` (radians), `round`
(0 square, 1 round, 2 glow), `image` (1 its piece of the picture, 0 its flat color), `fade`, and
`total` (how many dots). Letters, words and lines also have `word`, `line` (numbers from 0) and
`wide` (width and height of the ink in scene units).

## Letters in 3D

- Each letter carries only its own ink, at the place, stroke, shadow and animation the text has. It
  is drawn again with more pixels when it comes close, so it stays sharp. `d.size` is its ink width:
  scale it with `d.size *= 0.5`. `d.image = 0.0` paints its shape in `d.color`. Spaces are no dots.
- For thick letters, move each copy along the turned letter (the fragment below), 1 to 3 units apart:
  wider gaps show as slices from the side. Only copy 0 has the layer's shadow.
- At most 65,536 letters times copies. Not on a repeater. Put glow and blur effects after the program.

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

Thick letters that tumble in one after another (text layer):

```wgsl
//! dots letters
//! copies 40
//! param side color = #e0432a
fn scatter(d0: Dot) -> Dot {
  var d = d0;
  let away = 1.0 - ease_both(time * 0.8 - d.index * 0.18);
  d.turn = vec3f(0.35, -0.55, 0.0) + away * (d.pick - 0.5) * 9.0;
  d.pos += vec3f((d.pick.x - 0.5) * 900.0, -500.0, -900.0) * away;
  d.pos += turn(vec3f(0.0, 0.0, (copies * 0.5 - copy) * 2.0), d.turn);
  if (copy > 0.0) {
    d.image = 0.0;
    d.color = vec4f(side.rgb * mix(1.0, 0.25, copy / copies), 1.0);
  }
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
