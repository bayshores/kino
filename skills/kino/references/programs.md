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

## Five forms (the functions you define pick the form)

- `fn paint(uv: vec2f) -> vec4f`: the color at a point. uv is 0..1 over the layer's box, y down.
  Colors are plain RGBA (not premultiplied). `//! spill` lets it draw outside the box.
- `fn step(uv: vec2f) -> vec4f`: a picture that remembers. It runs 60 times a second; `was(uv)` is
  what it returned last time, and the result is the new state. `paint` shows it with `state(uv)`.
  Fluids, growth, erosion, trails, reaction-diffusion, heat. Values may leave 0..1. `step2` adds a
  second state (`was2`, `state2`), such as a velocity. The state stays on the canvas when the layer moves.
  It starts as all zeros, and `steps` runs share one `time`: plant seeds once with
  `if (was(uv).a == 0.0) { ... }` and return a = 1. Seeds planted on every step burn out and leave it blank.
- `fn scatter(d: Dot) -> Dot`: the layer broken into dots in 3D. `//! dots 40000` even tiles, or
  `//! dots 40000 ink` only where it is solid. Returned unchanged, they rebuild the layer exactly.
  On a text layer, `//! dots letters`, `words` or `lines` makes each one a dot (see below).
  `//! copies 40` runs it again for every `copy` 0..39: depth, echoes, walls.
- `fn bend(uv: vec2f) -> vec3f`: the layer as a 3D surface: give each point's place. `flat_at(uv)`
  is at rest. `//! grid 200` detail, `//! copies 7` draws it again with `copy` 0..6. An added
  `paint` colors it, with `normal`, `place` and `front`.

- `fn force(uv: vec2f) -> vec2f`: a real liquid. Return the push at a point (scene units a second,
  a second); kino keeps its volume and swirls it. On its own it carries the layer's picture away.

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
  (needs a depth map), `before(seconds, uv)` the layer as it was, `flow(uv)` how its picture moves.
- Others: `behind(uv)` and `soft_behind(uv, r)` the picture under it; an input `clip` gives
  `clip(uv)` lined up on the canvas, `clip_fit(uv)` filling this box, `clip_spot(id)` a solid place in it,
  `clip_flow(uv)` its motion where `clip(uv)` is, `clip_fit_flow(uv)` its motion where `clip_fit(uv)` is.
- Math: `noise fbm curl cells hash hash2 hash3 noise3 fbm3`, `rot(a)`, `turn(v, angles)`,
  `palette hsv oklch lum over remap smin`, `ease_in ease_out ease_both spring`,
  `circle rect line` (distances), `lit(color, normal, light)`. A name you define replaces kino's.

## Motion: `flow(uv)`

How far the picture at `uv` moved since the last 1/30 s, as a share of this layer's box: x right,
y down (`flow(uv) * size` is scene units). What is at `uv` now was at `uv - flow(uv)` then, so
`was(uv - flow(uv))` in a `step` drags the state along.

- With `//! rate 30` push by the whole `flow`; at the usual 60 ticks push by `flow(uv) * 0.5`.
- It is measured from pixels, so it counts the layer's own move on the canvas as well as the motion
  inside it. Flat areas follow the detail near them. A layer's first 1/30 s reads zero.
- Good up to about 7% of the canvas width per 1/30 s; faster motion reads wrong or as zero. It
  is rough at the edge of a moving shape and on the first tick after a cut: `smoothstep` the length.
- A 24 fps clip repeats some frames: those ticks read zero and the next one the whole move.

## Liquid: `force`

- `stream(uv)` is the liquid's velocity in scene units a second. In a `step`, `carried(uv)` is your
  state after the liquid moved it: `max(carried(uv) * 0.99, ink)` is smoke fed by `ink`.
- With no `step`, `origin(uv)` is where the picture now at uv began: `layer(origin(uv))` stays sharp.
- `fn wall(uv: vec2f) -> f32` returns 1 where nothing flows: `layer(uv).a` makes ink go around letters.
- `//! swirl 0..1` curls (0.1 usual, 0.5 busy) · `//! drag 0..20` slows it. `force` excludes `step2`.
- Hold a speed with `(wanted - stream(uv)) * 60.0`. Stir with `curl(uv * 2.0) * 1000.0`; push by a
  clip with `flow(uv) * size * 900.0`; let a color rise with `vec2f(0.0, -900.0) * was(uv).a`.

## Fragments

Datamosh, the last shot dragged in blocks by this one's motion (`inputs:{"old":"L2"}`):

```wgsl
//! input old
//! scale 1
//! rate 30
fn step(uv: vec2f) -> vec4f {
  if (time < 0.02) { return old(uv); }
  let block = (floor(uv * size / 24.0) + 0.5) * 24.0 / size;
  return was(uv - flow(block));
}
```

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
  let seeded = layer(uv).a * step(0.8, hash(floor(uv * size / 14.0))) * (1.0 - s.a);
  return vec4f(s.x + 0.8 * around.x + eat - feed * s.x, clamp(s.y + 0.4 * around.y + eat - (feed + 0.06) * s.y + seeded, 0.0, 1.0), 0.0, 1.0);
}
fn paint(uv: vec2f) -> vec4f { return vec4f(vec3f(state(uv).y * 3.0), 1.0); }
```

## What check says

`check` draws each program on and off and reads its pictures, never its name.

- `program_error`: it does not run at a checked time (the reason and the second are given), or the
  scene could not be drawn. A final render is refused until it does.
- `program_no_effect`: the picture is the same with it on and off. Change it until it shows, or remove it.
- `flashing`: more than 3 flashes a second over 2.8% of the frame that stop when the program is off.
- Motion, a filled frame and recolored text count as drawn: a moving program ends `held_static`,
  one that fills 20% of the frame with more than a flat color ends `void_text_monologue`, and
  `contrast` measures the letters the program draws.
- `check {pixels:false}` draws nothing, so it says programs were not judged.

## Getting past the obvious one

- Decide what the thing is made of (wax, tape, smoke, paper, wire, light, water) and what forces
  act on it. Code the forces; the look follows. Tie them to the story and the cut points.
- Read real pixels: color from the clip, motion from `flow`, outline from `edge`. A program that
  ignores its layer looks pasted on.
- Combine forms: `step` drives a `bend`, dots take their targets from footage, `behind` through dots.
- Finish it: it needs a start, a peak on a cut or a hit, and an end. Text stays readable long enough.
- Cost: a full-frame `step` with many steps, 200,000+ dots and long loops are the slow ones.
