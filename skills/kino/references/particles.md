# Particles

Overlays made inside kino: embers, sparks, snow, dust, rain, streaks, bokeh, fog and light
leaks, and hand-drawn pen strokes. No stock overlay file is needed.

## Particles and overlays

- Each generator is an effect (`effect:"embers"` and so on) that draws inside its layer's box.
  Put it on a carrier: a rectangle the size of the frame with `fillEnabled:false`,
  `strokeWidth:0`, and `blendMode:"add"` for light (embers, sparks, dust, bokeh, light-leaks) or
  the normal blend for things that cover (snow, rain, fog). A new layer goes on top;
  `move_layers` with `position:"below"` puts it behind a title.
- Settings: count, size, speed, direction (0 up, 90 right, 180 down), spread, gravity, wind,
  turbulence, lifetime, color and color2, opacity, softness, glow, flicker, trail, emitter
  (area, bottom, top, left, right, point with originX/originY), prewarm, seed and loop.
  `library {topic:"rules", name:"particles"}` has every range and default and names nine
  recipes; `library {topic:"rules", name:"particle-recipes", search:"snow-loop"}` gives one as
  the ops to send (leave out search for all nine).
- `variation` 0..1 spreads each dot's depth: size, speed, trail length, brightness, glow and
  color (color far, color2 near). A new dot effect (embers, sparks, snow, dust, rain, bokeh)
  starts at 0.6; `variation:0` keeps the look's own small jitter. `haze` 0..1 adds a soft bloom under them. `effect:"streaks"` (add blend) is a falling streak field with
  depth in one layer (code rain, light streaks); put it under a cut-out subject.
- `match_references {made:true}` places the made techniques your saved references' labels name (else your deck's unused cards) on song cues and subject shots: 'white flash' an overexpose, 'smear' a smear, each on a cut between two shots (a song cue's cut first; overexposes 1 s+ apart); hues ('pink and purple paint') a duotone recolor; 'color split' split-fields. It adds particles and splatters until the made share reaches the references' median (receipt '(aim: their median N%)').
- Its particles (embers, sparks, bokeh, dust, snow, rain, fog, streaks) take a measured color (label words, reference strip frame, the shot) with `color2` 50% toward white; with nothing measured they keep the look's own colors. Each color prints its source.
- Its splatter sits beside, above or below (side with most room, never over) the first box found: the marked subject (`mark_subject`), the saved footage scan's figure, the people scan's body or face, the busiest part of the shot's own small frame, else a corner guess by shot order; the receipt names which. A video over 1920 px on its long side is never decoded for color or place (no 4K decode): it falls back to the reference frame or a starting guess.
- Its cut-out one (cut_out, energy-aura, rim-light) comes back as a ready edit call; a composite label's call adds `match-made-bg`, a frame-size rectangle in the label's color between clip and subject (right under an existing cut-out). Left out, the receipt only names them; `made:["embers", "glow"]` your own list. Each is `match-made-<n>`: `update_animation` or `update_layer` changes it, `remove:true` takes it off. The receipt ends 'made share X of N moments before, Y of N after'; in 9:16 the card over its blurred copy takes the made element; an op the scene cannot take is listed under 'not placed'; the rest land.
- `links` N joins dots closer than N px with lines (a constellation, network): dust {count:14, links:320}.
- The picture at a time depends only on the settings, the seed and that time, so the look,
  the dashboard and every export show the same frame. `from` animates settings: count is read
  when each particle is born (lowering it lets living ones finish), speed, direction, wind and
  gravity bend paths smoothly, and colours, size and opacity change at once. lifetime, seed,
  loop, emitter and prewarm stay fixed.
- `loop` (seconds) repeats the picture exactly: use it for GIF, APNG and Lottie. Lottie keeps a
  generator as embedded frames (each distinct frame once), refuses one on the add blend, and
  refuses frames over 64 million pixels in all. A full-frame 1080p generator fits with render
  `options:{imageDPIRatio:"original"}`, 30 fps or less and a loop of 1 s or less.
- Counts are capped per look (embers 1,500, sparks 800, snow, dust and rain 2,000, bokeh 300,
  fog 64, light-leaks 16). Fewer, bigger particles cost less. The dashboard plays them at 30 fps;
  a 1080p video of fog or light-leaks takes about 0.1 s a frame (APNG about 0.5 s), a PNG sequence
  or GIF about 0.3 s.
- Embers and sparks twinkle fast; `check` reports flashing when big, bright twinkling particles
  cover much of the frame. Lower flicker, size or count to pass.
- Embers rising behind a title:

```json
{"op":"add_layer","layerType":"text","name":"title","properties":{"text":"Into the night","x":360,"y":440,"width":1200,"height":200,"fontSize":120,"fill":"#F4EFE6","textAlign":"center"}}
{"op":"add_layer","layerType":"rectangle","name":"embers","properties":{"x":0,"y":0,"width":1920,"height":1080,"fillEnabled":false,"strokeWidth":0,"blendMode":"add"},"animations":[{"effect":"embers","parameters":{"count":180}}]}
{"op":"move_layers","layers":["embers"],"position":"below","referenceId":"title"}
```

- In a later edit, change its settings by the name the receipt gave it (settings left out stay):

```json
{"op":"update_animation","layer":"embers","animation":"embers.effect","properties":{"to":{"count":240,"wind":30}}}
```

- A shower of sparks on a cue that dies out over 1.5 s (count and opacity fall to 0):

```json
{"op":"set_cues","cues":[{"name":"hit","time":2}]}
{"op":"add_layer","layerType":"rectangle","name":"sparks","properties":{"x":0,"y":0,"width":1920,"height":1080,"fillEnabled":false,"strokeWidth":0,"blendMode":"add"},"animations":[{"effect":"sparks","start":"cue:hit","duration":1.5,"from":{"count":400,"opacity":1},"parameters":{"count":0,"opacity":0,"prewarm":false,"originY":0.85,"speed":900}}]}
```

- Lightning, electric arcs: add_animation {layer, effect:"lightning", start, duration} draws white jagged bolts with glow, redrawn 12/s; from:[x,y], to:[x,y] (0..1 of the box) pin an arc.
- Bolts over a shot: {"op":"add_animation","layer":"shot","effect":"lightning","start":1,"duration":0.3,"parameters":{"bolts":4,"breaks":0.35}} (breaks: brushed dashes).
- library {topic:"search", search:"particles"} lists all nine looks (embers, sparks, bokeh, dust, snow, rain, fog, streaks, light-leaks), each with when it fits.

## Pen strokes: drawn lines and doodles

- `penSize` (px) draws each subpath of a path as one hand-made stroke: a filled outline in the `stroke` color that swells with a seeded pressure and tapers (`penTaperStart`, `penTaperEnd`: 0..1 of the stroke). `penJitter` (px) wobbles it, `penBoil` (8 to 12 a second) redraws the wobble, `penSeed` picks it. A draw-on keeps the tip tapered; `penOrder:"sequence"` draws subpaths one after another. Fields: library {topic:"rules", name:"pen"}.
- Few points a stroke, one doodle per subject, on a hit; people and faces come from footage (cut-out outline), not drawn by hand. check gives advice (never a gate) on `pen_too_thin` (under 2 px drawn), `boil_too_fast` (over 15 a second) and `doodle_clutter` (over 2 pen paths on screen together for 0.5 s). A cut-out outline takes the pen too: update_layer {layer:"clip-outline", properties:{penSize:6, penJitter:2, penBoil:12, frameRate:12}} draws it by hand, boiling on twos.
- `doodle:{kind, around?, pad?, seed?}` on a path layer draws one hand-made mark with the pen: circle, underline, double-underline, arrow, cross, check, star, sparkle, bracket, frame, scribble, spiral or burst. `around:"<layer>"` sizes it to that layer's box plus `pad` once, when the edit applies (send it again if the layer moves); a draw-on draws it stroke by stroke. Fields: library {topic:"rules", name:"doodle"}.
- `fillStyle:"hatch"`, `"crosshatch"` or `"scribble"` draws a shape's fill as pen strokes in the fill color, clipped to the shape: `hatchGap` (px between lines), `hatchAngle` (degrees, -41), `hatchSize` (pen width); the pen fields set its taper, wobble, seed and boil. A draw-on draws the lines one by one. Fields: library {topic:"rules", name:"hatch"}.

```json
{"op":"add_layer","layerType":"path","name":"mark","properties":{"x":300,"y":200,"width":200,"height":200,"path":"M20 180 L100 20 L180 180 M50 120 L150 120","fillEnabled":false,"stroke":"#FFD166","penSize":12,"penOrder":"sequence"}}
{"op":"add_animation","layer":"mark","preset":"trim","start":0.5,"duration":0.6}
{"op":"add_layer","layerType":"path","name":"ring","properties":{"doodle":{"kind":"circle","around":"mark","pad":16,"seed":3}},"animations":[{"preset":"trim","start":1.2,"duration":0.35}]}
{"op":"add_layer","layerType":"ellipse","name":"shade","properties":{"x":200,"y":120,"width":240,"height":240,"fill":"#2DD4BF","fillStyle":"crosshatch","hatchGap":14,"penSeed":2,"penBoil":12,"frameRate":12}}
```
