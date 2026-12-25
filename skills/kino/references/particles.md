# Particles

Overlays made inside kino: embers, sparks, snow, dust, rain, streaks, bokeh, fog and light
leaks. No stock overlay file is needed. Flames, smoke and blasts: [fire](fire.md). Hand-drawn pen
strokes, doodles and hatching: drawing.

## Particles and overlays

- Each generator is an effect (`effect:"embers"` and so on) that draws inside its layer's box.
  Put it on a carrier: a rectangle the size of the frame with `fillEnabled:false`,
  `strokeWidth:0`, and `blendMode:"add"` for light (embers, sparks, dust, bokeh, light-leaks) or
  the normal blend for things that cover (snow, rain, fog). A new layer goes on top;
  `move_layers` with `position:"below"` puts it behind a title.
- Settings of every generator: size, speed, direction (0 up, 90 right, 180 down), wind,
  turbulence, color and color2, opacity, flicker and seed; the dots also have count. Sparks,
  snow, dust, rain and streaks add spread, gravity, lifetime, emitter (area, bottom, top, left,
  right, point with originX/originY), prewarm and loop. `library {topic:"effects",
  name:"<effect>"}` lists exactly what one takes.
  `library {topic:"rules", name:"particles"}` has every range and default and names nine
  recipes; `library {topic:"rules", name:"particle-recipes", search:"snow-loop"}` gives one as
  the ops to send (leave out search for all nine).
- `effect:"streaks"` (add blend) is a falling streak field with
  depth in one layer (code rain, light streaks); put it under a cut-out subject.
- `match_references {made:true}` places the made techniques your saved references' labels name (else your deck's unused cards) on song cues and subject shots: 'white flash' an overexpose, 'smear' a smear, each on a cut between two shots (a song cue's cut first; overexposes 1 s+ apart); hues ('pink and purple paint') a duotone recolor; 'color split' split-fields. It adds particles and splatters until the made share reaches the references' median (receipt '(aim: their median N%)').
- Its particles (embers, sparks, bokeh, dust, snow, rain, fog, streaks) take a measured color (label words, reference strip frame, the shot) with `color2` 50% toward white; with nothing measured they keep the look's own colors. Each color prints its source.
- Its splatter sits beside, above or below (side with most room, never over) the first box found: the marked subject (`mark_subject`), the saved footage scan's figure, the people scan's body or face, the busiest part of the shot's own small frame, else a corner guess by shot order; the receipt names which. A video over 1920 px on its long side is never decoded for color or place (no 4K decode): it falls back to the reference frame or a starting guess.
- Its cut-out one (cut_out, energy-aura, rim-light) comes back as a ready edit call; a composite label's call adds `match-made-bg`, a frame-size rectangle in the label's color between clip and subject (right under an existing cut-out). Left out, the receipt only names them; `made:["embers", "glow"]` your own list. Each is `match-made-<n>`: `update_animation` or `update_layer` changes it, `remove:true` takes it off. The receipt ends 'made share X of N moments before, Y of N after'; in 9:16 the card over its blurred copy takes the made element; an op the scene cannot take is listed under 'not placed'; the rest land.
- The picture at a time depends only on the settings, the seed and that time, so the look,
  the dashboard and every export show the same frame. `from` animates settings, and
  each frame is drawn whole from the settings at its time: a falling count takes particles away at
  once (fade opacity too for a soft end), and a changed speed, direction, wind or gravity moves
  every particle's whole path, so a big change makes them jump. lifetime, seed, loop, emitter and
  prewarm stay fixed.
- `loop` (seconds; sparks, snow, dust, rain and streaks) repeats the picture exactly: use it for
  GIF, APNG and Lottie. Lottie keeps a
  generator as embedded frames (each distinct frame once), refuses one on the add blend, and
  refuses frames over 64 million pixels in all. A full-frame 1080p generator fits with render
  `options:{imageDPIRatio:"original"}`, 30 fps or less and a loop of 1 s or less.
- More count stops adding dots at 560 for embers, 105 for bokeh and 190 for sparks (48 drawn at
  once); snow, dust, rain and streaks draw every one, up to 2,000. Count 0 still draws a few
  embers, sparks and bokeh: fade opacity to 0 to end them. Fog and light-leaks have no count: each
  is one soft wash over the whole box, set by size and opacity. The dashboard plays them at 30 fps;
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

- Lightning, electric arcs: add_animation {layer, effect:"lightning", start, duration} draws white jagged bolts with glow, redrawn 12/s; `parameters:{startX, startY, endX, endY}` (0..1 of the box) pin an arc between two points; `rate` redraws a second, `life` the share of each it is lit, `flash` lights the layer.
- Bolts over a shot: {"op":"add_animation","layer":"shot","effect":"lightning","start":1,"duration":0.3,"parameters":{"startX":0.2,"startY":0,"endX":0.7,"endY":0.9,"breaks":0.35}} (breaks: brushed dashes; one effect is one bolt, add more for more).
- library {topic:"search", search:"particles"} lists all nine looks (embers, sparks, bokeh, dust, snow, rain, fog, streaks, light-leaks), each with when it fits.
