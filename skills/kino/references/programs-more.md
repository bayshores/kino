# GPU programs: letters, motion, time, liquid, transitions, whole examples

Read [programs](programs.md) first: the five forms, the header lines and what a program can read.

## Letters in 3D

- Each letter carries only its own ink, at the place, stroke, shadow and animation the text has. It
  is drawn again with more pixels when it comes close, so it stays sharp. `d.size` is its ink width:
  scale it with `d.size *= 0.5`. `d.image = 0.0` paints its shape in `d.color`. Spaces are no dots.
- For thick letters, move each copy along the turned letter (the fragment below), 1 to 3 units apart:
  wider gaps show as slices from the side. Only copy 0 has the layer's shadow.
- At most 65,536 letters times copies. Not on a repeater. Put glow and blur effects after the program.

## Dots that remember: `fly`

`fn fly(d: Dot) -> Dot` runs for every dot on every tick (`rate`, `steps`), and what it returns is
kept. Then kino moves the dot: `pos += vel * dt`, `turn += spin * dt`. `scatter` is optional and
only decides how the kept dot is drawn. Works with tiles, `ink`, letters, words and lines.

- More on a Dot: `vel` (scene units a second, y down), `spin` (radians a second), `age` (seconds; 0
  on its first tick: set its start there; return 0 to start it again), `mem` (your own vec4f).
- It reads what `step` reads, and `uv_of(d.pos)`. With `force`: `d.vel = vec3f(stream(uv_of(d.pos)), 0.0)`.
- `crowd(d, radius)` gives `count`, `pos` and `vel` (means of the others) and `push` (away from close
  ones). The radius stops at 0.15 of the scene's long side.
- `//! solid 1` (0..1 of their size): dots do not pass through each other. `d.solid = 0.0` lets one
  through. The floor and side walls are the scene's edges, or `//! floor 200` and `//! walls -300 300`
  from the layer's middle, or `open`. `//! bounce 0.2`, `//! friction 0.5`.
- Solid is flat (x, y, `turn.z`). Fast or small dots need `//! steps 4`.
  Keep dots apart when they turn solid: letters whose strokes cross then stay crossed, or hang.
- At most 200,000 dots with memory, 60,000 with `crowd` or `solid` (2,000 solid letters, words or
  lines). `copies` share one memory.

A word thrown up, falling in a pile:

```wgsl
//! dots letters
//! solid 0.95
//! walls -300 300
//! bounce 0.3
//! steps 4
fn fly(d0: Dot) -> Dot {
  var d = d0;
  if (d.age == 0.0) {
    d.vel = vec3f(-d.pos.x * 0.95, -1100.0 - 500.0 * d.pick.y, 0.0);
    d.spin.z = (d.pick.z - 0.5) * 12.0;
  }
  d.vel.y += 2600.0 * dt;
  return d;
}
```

### Letters as solid bodies

Solid letters, words and lines meet by their ink, not their box: they tip over, lean and lie in each
other's gaps. `//! solid on rock` also lands them on the solid part of an input (a logo, a cut-out
person), which pushes them when its layer moves. Motion inside a clip pushes but does not drag them.
With `d.solid = 0.0` a letter passes other letters and still lands on the input.

```wgsl
//! dots letters
//! input rock
//! solid on rock
//! bounce 0.2
//! steps 4
fn fly(d0: Dot) -> Dot {
  var d = d0;
  if (d.age == 0.0) {
    d.pos = vec3f(d.home.x, -650.0 - d.pick.x * 1100.0, 0.0);
    d.spin.z = (d.pick.y - 0.5) * 5.0;
  }
  d.vel.y += 1500.0 * dt;
  return d;
}
```

## Sun, shadow, focus, shutter: `scatter`, `fly` and `bend`

Header lines, each off when left out:
- `//! sun <x> <y> <z>`: where the light is, as a direction from the layer (x right, y down, z toward
  the viewer, at least a little). Turned dots and surfaces get lighter and darker with it.
- `//! shadow <0..1> [softness 0..1]`: they shadow each other and the layer's flat plane (z = 0), so
  what stands off it (`d.pos.z`) shows a shadow on the picture under it. Letters cast their ink.
  Shadows soften with height. Glows (`d.round = 2`) cast none.
- `//! ball [roughness 0..1]`: dots with `d.round = 1` are balls that meet as balls: beads, sand.
  Not for text dots. In a `bend`'s `paint`, `shade(color, normal, rough)` is the same light.
- `//! focus <z> <strength 0..1>`: sharp at that z, soft nearer and farther. Add
  `//! param focus -1500..600 = 0` and animate it to rack focus.
- `//! shutter <0..360>`: motion blur along each dot's own way; 180 is film. It never doubles the
  scene's own motion blur. Up to 24 draws a frame, so put it on last with many dots.

Only this program's dots blur and shadow each other: `focus` leaves the picture under them sharp.
Letters that land on a picture, with their shadows:

```wgsl
//! dots letters
//! sun -0.6 -0.8 1
//! shadow 0.6 0.4
//! focus 0 0.7
//! param focus -1500..600 = 0
//! shutter 180
fn scatter(d0: Dot) -> Dot {
  var d = d0;
  let t = clamp(time * 1.6 - d.index * 0.12, 0.0, 1.0);
  let up = pow(1.0 - t, 3.0);
  d.pos += vec3f(-260.0, 120.0, 900.0) * up;
  d.pos.z += 70.0;
  d.turn = vec3f(1.1, -0.6, 0.5) * up;
  return d;
}
```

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

## Music

A receipt that says a program "hears nothing" means the scene has no sound; "no beat to follow" means
run `detect_beats` on the song or set the project's rhythm.

A word that hangs heavier where the song is heavy, and tears into strips on a hit:

```wgsl
//! spill
fn paint(uv: vec2f) -> vec4f {
  let x = clamp(uv.x, 0.0, 0.999) * 7.0;
  let weight = mix(band(i32(x)), band(i32(x) + 1), ease_both(fract(x)));
  let p = vec2f(uv.x, uv.y / (1.0 + weight * 0.8 + bass * 0.3 * sin(uv.x * PI)));
  let strip = hash(vec2f(floor(p.y * 9.0), beats)) - 0.5;
  return layer(p + vec2f(strip * hit * 0.12, 0.0));
}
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
