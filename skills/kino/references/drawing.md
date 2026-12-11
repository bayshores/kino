# Drawing

Hand-drawn marks made inside kino: pen strokes, doodles, hatched fills and line art traced from
footage. No stock drawing file is needed.

## Pen strokes: drawn lines and doodles

- `penSize` (px) draws each subpath of a path as one hand-made stroke: a filled outline in the `stroke` color that swells with a seeded pressure and tapers (`penTaperStart`, `penTaperEnd`: 0..1 of the stroke). `penJitter` (px) wobbles it, `penBoil` (8 to 12 a second) redraws the wobble, `penSeed` picks it. A draw-on keeps the tip tapered; `penOrder:"sequence"` draws subpaths one after another. Fields: library {topic:"rules", name:"pen"}.
- Few points a stroke, one doodle per subject, on a hit; people and faces come from footage (cut-out outline), not drawn by hand. check gives advice (never a gate) on `pen_too_thin` (under 2 px drawn), `boil_too_fast` (over 15 a second) and `doodle_clutter` (over 2 pen paths on screen together for 0.5 s). A cut-out outline takes the pen too: update_layer {layer:"clip-outline", properties:{penSize:6, penJitter:2, penBoil:12, frameRate:12}} draws it by hand, boiling on twos.
- `doodle:{kind, around?, pad?, seed?}` on a path layer draws one hand-made mark with the pen: circle, underline, double-underline, arrow, cross, check, star, sparkle, bracket, frame, scribble, spiral or burst. `around:"<layer>"` sizes it to that layer's box plus `pad` once, when the edit applies (send it again if the layer moves); a draw-on draws it stroke by stroke, at a hand's speed (slow start, then even) unless you give an easing. check says `doodle_off_target` (advice) when that layer has since moved: send the doodle again. Fields: library {topic:"rules", name:"doodle"}.
- `poses:{paths, every?, loop?, start?}` on a path layer draws it as 2 to 24 poses (the same mark, a little different each time), hand-animated: kino draws the in-betweens point by point and holds each drawing on twos (the layer gets `frameRate:12` when it has none). `every` (s, whole drawings) runs from pose to pose: 0.0833 swaps poses (a flicker), 0.25 draws two in-betweens (a wiggle). `loop` true cycles, `"pingpong"` goes back and forth, false plays once. `doodle:{kind, poses:3, wiggle?}` draws the mark 3 times as its poses, each copy's points moved by `wiggle` (0.03 of the box: 2 to 4%, tips and stroke ends half again; 0.01 is faint), so the mark itself wiggles in place. Small loops only (an arrow, a sparkle, a ring), not a character. Fields: library {topic:"rules", name:"poses"}.
- `fillStyle:"hatch"`, `"crosshatch"` or `"scribble"` draws a shape's fill as pen strokes in the fill color, clipped to the shape: `hatchGap` (px between lines), `hatchAngle` (degrees, -41), `hatchSize` (pen width); the pen fields set its taper, wobble, seed and boil. A draw-on draws the lines one by one. Fields: library {topic:"rules", name:"hatch"}.

```json
{"op":"add_layer","layerType":"path","name":"mark","properties":{"x":300,"y":200,"width":200,"height":200,"path":"M20 180 L100 20 L180 180 M50 120 L150 120","fillEnabled":false,"stroke":"#FFD166","penSize":12,"penOrder":"sequence"}}
{"op":"add_animation","layer":"mark","preset":"trim","start":0.5,"duration":0.6}
{"op":"add_layer","layerType":"path","name":"ring","properties":{"doodle":{"kind":"circle","around":"mark","pad":16,"seed":3}},"animations":[{"preset":"trim","start":1.2,"duration":0.35}]}
{"op":"add_layer","layerType":"ellipse","name":"shade","properties":{"x":200,"y":120,"width":240,"height":240,"fill":"#2DD4BF","fillStyle":"crosshatch","hatchGap":14,"penSeed":2,"penBoil":12,"frameRate":12}}
```

A wiggling arrow pointing at the mark, a flickering sparkle, and a line drawn in two poses that sways back and forth:

```json
{"op":"add_layer","layerType":"path","name":"pointer","properties":{"doodle":{"kind":"arrow","around":"mark","poses":3},"poses":{"every":0.25}}}
{"op":"add_layer","layerType":"path","name":"twinkle","properties":{"x":700,"y":160,"width":120,"height":120,"stroke":"#FFD166","doodle":{"kind":"sparkle","poses":3},"poses":{"every":0.0833}}}
{"op":"add_layer","layerType":"path","name":"sway","properties":{"x":300,"y":600,"width":400,"height":80,"fillEnabled":false,"stroke":"#FFFFFF","penSize":8,"poses":{"paths":["M0 40 C100 0 300 80 400 40","M0 40 C100 80 300 0 400 40"],"every":0.25,"loop":"pingpong"}}}
```

## Line art from footage

- `trace_image {layer:"<clip>", lines:true}` draws a clip's subject as line art: edges thinned to open one-pixel strokes inside its cut-out (cut_out first; without one it traces the whole frame and warns), one drawing every second frame, held until the next. The result is a path layer above the clip that follows its place and size, so stroke, strokeWidth, draw-on and the pen fields style it like any path. `detail` (0 to 1, default 0.5) keeps more edges; `frameRate` sets drawings a second. A person or face is drawn this way, from footage, not by a doodle.
