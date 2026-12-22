# GPU programs: motion, time, liquid, transitions, reduced motion, speed

Read [programs](programs.md) first. More: [programs-3d](programs-3d.md), [programs-examples](programs-examples.md).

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

## Other moments: `before` and `after`

- `before(seconds, uv)` and `after(seconds, uv)` read this layer, `clip_before`, `clip_after`,
  `clip_fit_before` and `clip_fit_after` an input `clip`; in a transition `from_shot_before`,
  `from_shot_after`, `to_shot_before` and `to_shot_after`. In `paint`, `scatter` and `bend`, not `step`.
- `//! history 24 every 0.04` keeps 24 frames each way, so it reaches 24 x 0.04 s = about 1 s; further
  asks get the last one. `every` goes up to 1, `history` to 48. In between, two frames mix; add
  `sharp` to the line to show the nearer one when a wide `every` leaves ghosts.
- `before(time - 1.0, uv)` in one area plays to second 1 and freezes there, as far as history reaches.
- A clip that has not started or is over holds its first or last frame.
- Each picture's `before` and `after` count apart: at most 192 frames in all. Past about 30 at 1080p
  they are kept smaller, so softer. A jump draws them all once; playing on draws one more of each.

Slit-scan, the left edge a second old and the right edge a second ahead:

```wgsl
//! history 24 every 0.04
fn paint(uv: vec2f) -> vec4f {
  let away = (uv.x - 0.5) * 1.9;
  if (away < 0.0) { return before(-away, uv); }
  return after(away, uv);
}
```

## Shutter: `//! shutter 0.5`

Fine texture that shimmers in a move, or a fast shape that strobes, needs a shutter: `paint` is drawn
at 12 moments across the open time and averaged. The number is the share of a frame it is open (over 1:
degrees, 180 is film); a second number is how many moments, 2 to 32: `//! shutter 0.5 20`.

- What moves by `time` or `progress` blurs. Pictures (`layer`, `state`, `was`, inputs) stay at the
  frame's own moment, and `step` and `force` run as before: only their `paint` is averaged.
- It costs that many times the `paint`: 12 moments of a 3 ms paint are 36 ms, and they share one budget of
  loop turns. Lower the count first when `check` says `program_slow`. A still frame needs none.
- On `scatter`, `fly` and `bend` it blurs each dot's or surface's own way ([programs-3d](programs-3d.md)).

## Liquid: `force`

- `stream(uv)` is the liquid's velocity in scene units a second. In a `step`, `carried(uv)` is your
  state after the liquid moved it: `max(carried(uv) * 0.99, ink)` is smoke fed by `ink`.
- With no `step`, `origin(uv)` is where the picture now at uv began: `layer(origin(uv))` stays sharp.
- `fn wall(uv: vec2f) -> f32` returns 1 where nothing flows: `layer(uv).a` makes ink go around letters.
- `//! swirl 0..1` curls (0.1 usual, 0.5 busy) · `//! drag 0..20` slows it. `force` excludes `step2`.
- Hold a speed with `(wanted - stream(uv)) * 60.0`. Stir with `curl(uv * 2.0) * 1000.0`; push by a
  clip with `flow(uv) * size * 900.0`; let a color rise with `vec2f(0.0, -900.0) * was(uv).a`.

Letters that burn away into smoke:

```wgsl
//! spill
//! swirl 0.3
fn force(uv: vec2f) -> vec2f { return vec2f(noise(vec2f(uv.x * 9.0, time * 2.0)) - 0.5, -1.4) * was(uv).a * 900.0; }
fn step(uv: vec2f) -> vec4f { let ink = layer(uv); return max(carried(uv) * 0.992, vec4f(ink.rgb, 1.0) * ink.a * step(time, 1.2)); }
fn paint(uv: vec2f) -> vec4f { let s = state(uv); return vec4f(s.rgb / max(s.a, 0.001), smoothstep(0.02, 0.7, s.a)); }
```

## Transitions: the change from one shot to the next

The same program, reading two moving pictures. `from_shot(uv)` is the shot that leaves, `to_shot(uv)`
the one that arrives (`soft_from`, `soft_to` with a radius: blurred; `from_shot_mirror`, `to_shot_mirror`: mirrored past the frame's edges). uv covers the whole frame, and
both keep moving under it. Two layers, clips or recipes in one scene, or scenes in a sequence
(`transition` for every join, `transitions[]` one per join):

```json
{"op":"transition","name":"program","out":"clip1","in":"clip2","dur":0.8,"code":"<WGSL>","params":{"heat":2}}
{"op":"add_sequence","properties":{"name":"Film"},"scenes":["a","b"],"transition":{"type":"program","duration":0.8,"code":"<WGSL>"}}
```

- `at` is its start in seconds, as for every transition; left out, it is centered on the cut. Clips play
  on through it, or hold their edge frame when the media ends; the answer says which. A program on the
  leaving layer stays on until the change is over. The same `id` again changes it.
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

## Programs in `compose`, and reduced motion

A beat takes your code for its change, and for its own clip, picture or title. Both are saved with the
beat, so composing the scene again keeps them:

```json
{"op":"compose","duration":7,"beats":[
 {"recipe":"hook-slam","id":"hook","text":"Stop guessing","program":{"code":"<WGSL>","params":{"high":0.3}}},
 {"recipe":"cta-end","text":"Try it free","transition":{"type":"program","code":"<WGSL>","duration":0.6}}]}
```

- `program` runs for the whole beat, or from `start` (seconds after the beat begins) for `duration`.
  `inputs` name a layer or a beat's id. The change is centered on the cut (0.8 s unless given).

With reduced motion a program does not run. Say what is drawn instead, or the layer is shown as it is:
`//! still 0.5` holds the program at half of its `progress`, and `fn still(uv: vec2f) -> vec4f` draws its
own picture (it cannot read `state` or `was`). A transition becomes a short dissolve. A title that
sways, and holds a gentle bend when motion is reduced:

```wgsl
//! spill
//! param high 0..1 = 0.12
fn wave(uv: vec2f, t: f32) -> vec4f { return layer(uv + vec2f(0.0, sin(uv.x * 7.0 + t) * high)); }
fn paint(uv: vec2f) -> vec4f { return wave(uv, time * 4.0); }
fn still(uv: vec2f) -> vec4f { return wave(uv, 0.0); }
```

## Speed

A program that takes over 100 ms of GPU time a frame at the scene's size is a `program_slow` warning
from `check`, with the number (estimated from the small frames it draws) and what to lower. What costs
most: loop turns times noise calls for each pixel, then `dots` and `copies` that cover each other, then
`rate` and `steps`. A program so heavy that the GPU stops it is an error with its name. Noise in
`step` is drawn once a tick into the state, which can be smaller than the frame; `paint` only reads it:

```wgsl
//! spill
fn step(uv: vec2f) -> vec4f {
  let push = vec2f(fbm(uv * 4.0 + time) - 0.5, 0.35) * 0.03;
  return max(was(uv + push) * 0.96, layer(uv));
}
fn paint(uv: vec2f) -> vec4f { return max(state(uv) * 0.8, layer(uv)); }
```
