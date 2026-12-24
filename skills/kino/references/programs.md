# GPU programs: write the effect yourself

`effect:"program"` runs WGSL you write on a layer's real pixels: text, footage, shapes, a group or a
script layer. Use it whenever the idea is a thing the catalog does not have. Write what the
picture does in this film; do not start from a named effect.

```json
{"op":"add_animation","layer":"title","effect":"program","name":"ink bleed",
 "code":"<WGSL>","params":{"heat":2},"inputs":{"clip":"L3"}}
```

- `update_animation {animation, properties:{params:{heat:4}}}` changes a setting (with `layer`,
  `animation:"program"` means that layer's; unnamed ones are called `<layer word> program`); `code` swaps the
  program and keeps the settings it still declares. A mistake is refused with its line.
- `from:{heat:0}` with `params:{heat:4}`, `duration` and `easing` moves a setting over time.
- A program given a `duration` ends there and the layer is plain again. `hold:true` keeps it on: settings keep
  their last values, `progress` stays 1 and `time` runs on. The receipt says when one ends early.
- In `compose`, a beat takes `program:{code, params}` and `transition:{type:"program", code}`; reduced motion
  draws `fn still(uv)` or holds `//! still 0.5` ([programs-more](programs-more.md)).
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
  On a text layer, `//! dots letters`, `words` or `lines` makes each one a dot, `//! dots text` all of it one.
  `//! copies 40` runs it again for every `copy` 0..39: depth, echoes, walls.
  `fn fly(d: Dot) -> Dot` gives the dots a memory (`vel`, `spin`, `age`, `mem`): throw, chase, flock,
  pile up, land on another layer: [programs-3d](programs-3d.md).
- `fn bend(uv: vec2f) -> vec3f`: the layer as a 3D surface: give each point's place. `flat_at(uv)`
  is at rest. `//! grid 200` detail, `//! copies 7` draws it again with `copy` 0..6. An added
  `paint` colors it, with `normal`, `place` and `front`.
- `fn solid(p: vec3f) -> f32`: a whole place with real depth (a canyon, a hall, houses made of letters) that
  the scene's camera flies through and other layers stand in: [drawn-places](drawn-places.md). `//! model bust` puts a scanned 3D object in it, or makes dots of it: [models](models.md).
- `fn force(uv: vec2f) -> vec2f`: a real liquid. Return the push at a point (scene units a second,
  a second); kino keeps its volume and swirls it. On its own it carries the layer's picture away.

A Dot has: `home` (uv), `index`, `id` 0..1, `pick` (vec3f, random), `color` (vec4f), `pos` (vec3f, scene
units from the layer's middle, z toward the viewer), `size` (f32, its width), `stretch` (vec2f: times `size` it is width and height, so it starts as
(1, height / width): multiply it, `d.stretch *= vec2f(1.0, 0.5)`; setting it squashes letters), `turn` (vec3f, radians), `round`
(0 square, 1 round, 2 glow), `image` (1 its piece of the picture, 0 only its flat color; a `color` you set shows either way), `fade`, and
`total` (how many dots). Letters, words and lines also have `word`, `line` (numbers from 0) and
`wide` (width and height of the ink in scene units).

**Before writing**, read [programs-3d](programs-3d.md) for letters in 3D, dots with a memory and light;
[programs-more](programs-more.md) for picture motion (`flow`), other moments, a liquid (`force`) or a change
between two shots (`from_shot`, `to_shot`); [programs-examples](programs-examples.md) for whole programs.

## Header lines

`//! param heat 0..4 = 2` · `//! param ink color = #e23b1e` · `//! input clip` (another layer, up to 8; `clip x3` draws it 2 or 3 times finer, for words a program goes close to) ·
`//! rate 60` · `//! steps 4` (runs per tick) · `//! scale 0.5` (state size against the scene) ·
`//! history 24 every 0.04` (frames kept for `before` and `after`) · `//! lens 1500` (camera distance: small is wide) ·
`//! data bites` (a [list of rows](data-lists.md): `bites(i)`, `bites_at(t)`, and `bites_body(p, start, end)`: a creature, road or words bending along a path; do not paste tables of numbers) ·
`//! use ink` (functions [several programs share](data-lists.md), saved once with `set_code`) ·
`//! shutter 0.5` ([motion blur](programs-more.md) inside `paint`) · `//! blend add` · `//! keep layer` (the layer stays under its dots) · `//! spill` ·
`//! sun`, `shadow`, `ball`, `focus`: light and lens for 3D, see [programs-3d](programs-3d.md)

## What it can read

- Given: `time` (seconds since its `start`; without one it starts when the layer comes on), `progress` 0..1, `duration`, `frame`, `seed`, `size`
  (this layer, scene units), `aspect`, `cell` (one pixel in uv), `copy`, `copies`.
- uv belongs to the layer, not to the canvas: on a layer at x -329, `uv * size` is 329 px off. `on_canvas(uv)` is the
  point in scene pixels, as you place layers, and `from_canvas(vec2f(960.0, 540.0))` the uv of a scene point.
  Footage larger than the canvas is read whole in `paint`, `scatter` and `bend`; `step`, `fly`, `before` and `after` see its part on the canvas.
- This layer: `layer(uv)`, `layer_mirror` (goes on mirrored past the edges), `layer_wrap`, `layer_hold`, `soft(uv, radius)` blurred,
  `edge(uv)` distance to its outline in scene units (negative inside), `depth(uv)` 0 near to 1 far
  (after `depth {layer}`; lamps with shadows, fog, flying through a photo:
  [inside-a-shot](inside-a-shot.md)), `before(seconds, uv)` the layer as it was, `after` as it will be, `flow(uv)` how its picture moves.
- Others: `behind(uv)` and `soft_behind(uv, r)` the picture under it; an input `clip` gives
  `clip(uv)` what `clip` shows at that point of the canvas, whatever the size of either layer, `clip_fit(uv)` filling this box, `clip_mirror` and `clip_fit_mirror` the same going on mirrored past its edges, `clip_spot(d.id)` a solid place in it (all dots together cover its shape evenly),
  `clip_flow(uv)` its motion where `clip(uv)` is, `clip_fit_flow(uv)` its motion where `clip_fit(uv)` is.
  `mark_edge(uv)` and `mark_fit_edge(uv)` are how far it is from the outline of the input `mark`, below 0 inside:
  `mix(edge(uv), mark_fit_edge(uv), progress)` melts this layer into it, whatever the two are.
- Where words are: for a text input `note`, `note_words()` is how many and `note_word(i)` the box around one's
  ink: `.mid` and `.half` (uv of the box of the layer that has the program, never of the frame), `.word`, `.line`, `.shown`. Also `note_letter(i)`, `note_line(i)`, and
  `layer_word(i)` for a text layer itself. Paper, ink or creatures then fit the words; never guess widths.
- **To feed words, masks or maps to a program, give it a `visible:false` layer or group as input.** It is never
  drawn or judged by `check`, and the program reads it whole, with its animations. (`opacity:0` is not needed.)
- A picture shrunk or seen at a steep angle (perspective words, a tunnel) turns to stripes: with your own
  `at`, read `layer_wide(at, dpdx(at), dpdy(at))` (inputs: `clip_wide`, `clip_fit_wide`) in `paint`.
- The music as the scene plays it now: `bass mids treble loud` and `band(0)`..`band(7)` (low to high),
  0..1 against this scene's own loud parts; `hit` jumps to 1 on an onset and is gone in about 0.4 s;
  `beat` and `bar` run 0..1 since the last one; `beats` counts them. In `step` they are the tick's own.
- Math: `noise fbm curl cells`, `noise3 fbm3` (vec3f), `hash hash2 hash3` (1, 2, 3 numbers from a vec2f), `hash31 hash33` (1, 3 from a vec3f), `rot(a)`, `turn(v, angles)`,
  `palette hsv oklch lum over remap smin`, `ease_in ease_out ease_both spring`,
  `circle(p, r)`, `rect(p, half_size, corner)`, `line(p, a, b)` (distances from p; negative is inside), `lit(color, normal, light)`. A function, constant or struct of your own may have any of kino's names: your code then means yours.

## What check says

`check` draws each program on and off and reads its pictures, never its name.

- `program_error`: it does not run at a checked time (the reason and the second are given), or the
  scene could not be drawn. A final render is refused until it does.
- `program_no_effect`: the picture is the same with it on and off. Change it until it shows, or remove it.
- `program_slow`: over 100 ms of GPU time a frame, or its loops ran out of turns and part of the picture is cut
  short. `//! show cut` in the code paints those pixels magenta: fewer or cheaper turns, or leave early. (Yellow: a drawn place ran out of steps.)
- `flashing`: more than 3 flashes a second where one patch of at least 2.8% of the frame turns brighter and
  darker (or to a strong red and back) together, a fifth or more of that change is the program's, and it stops when the program is off. The worst second and the place are given. Moving grain,
  rain or knit is no flash.
- Motion, a filled frame and recolored text count as drawn: a moving program ends `held_static`,
  one that fills 20% of the frame with more than a flat color ends `void_text_monologue`, and
  `contrast` measures the letters the program draws. Two texts `overlap` only where the drawn picture shows both.
- `check {pixels:false}` draws nothing, so it says programs were not judged, and says nothing of overlaps under one.

## Try many before choosing

`look {mode:"variants", layer, programs:[...]}` draws 2 to 24 tries on the layer's real frames, on one
sheet beside the layer as it is now, and saves nothing in the project:

```json
{"mode":"variants","layer":"title","programs":[
 {"name":"wax","code":"<WGSL>","params":{"heat":[0.5,3]},"count":3},
 {"name":"smoke","code":"<WGSL>"},
 {"params":{"push":[0,200],"ink":["#e23b1e","#f0e4d0"]},"count":6}]}
```

- `{"grow":true,"count":8}`: kino writes new programs itself, different ones on every call.
  `look {mode:"variants", layer}` alone grows 12. Steer with `grow:{form:"paint|step|scatter|bend",
  energy:0..1, readable:false, colors:["#e23b1e"], seed}` and `inputs:{other:"L3"}`. Take good ones
  further: `grow:{from:"V3"}` changes one part, `grow:{from:["V3","V7"]}` crosses two, `from:"now"`
  uses the layer's program. Then `inspect` the picked one and rewrite its code for this story.
- An entry with `code` is a whole program (`params inputs data start duration from easing` as in
  `add_animation`). Without code it samples the program already on the layer. `[low, high]` is a
  range, a longer list or colors are choices, `count` is how many tries it makes (6).
- `anim:"A3"` puts the codes in that program's place instead of on top of it. `times:[0.5,1.5,3]` picks
  the moments (3 at most); without it kino spreads them over the time the layer is visible.
- Left out, with the reason: does not compile (with its line), does nothing, blank, a near copy.
  The rest are V1, V2... with the most different first; one that a recent video used comes last.
- `edit {op:"pick_variant", variant:"V7"}` puts it on the layer (`sheet:2` for an older sheet; the last 4
  are kept). Write tries with different materials and forces, not one idea with new numbers.
- Whole ideas, before there is a layer: `look {mode:"variants", ideas:[{name, ops}]}` (ideas reference).
- After a final render kino remembers its programs. `check` rule `seen_before` says when one has the
  code of a recent video's program, or looks close to it.

## Getting past the obvious one

- Decide what the thing is made of (wax, tape, smoke, paper, wire, light, water) and what forces act on it. Code the forces; the look follows. Tie them to the story and the cut points.
- Read real pixels: color from the clip, motion from `flow`, outline from `edge`. A program that
  ignores its layer looks pasted on.
- Combine forms: `step` drives a `bend`, dots take their targets from footage, `behind` through dots. Finish it: it needs a start, a peak on a cut or a hit, and an end. Text stays readable long enough.
- Cost: a full-frame `step` with many steps, 200,000+ dots and long loops are the slow ones.
