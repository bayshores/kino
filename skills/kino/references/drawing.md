# Drawing

Hand-drawn marks made inside kino: ink strokes, doodles, hatched shading and line art traced from
footage. No stock drawing file is needed.

## Drawn lines and doodles

- `doodle:{kind, around?, pad?, seed?}` on a path layer draws one mark as a line: circle, underline, double-underline, arrow, cross, check, star, sparkle, bracket, frame, scribble, spiral or burst. `around:"<layer>"` sizes it to that layer's box plus `pad` once, when the edit applies (send it again if the layer moves). `seed` 0 is the even shape, another number a slightly uneven one. Its line is `stroke` and `strokeWidth`; a draw-on (preset "trim") draws it at a hand's speed (slow start, then even) unless you give an easing. check says `doodle_off_target` (advice) when that layer has since moved. Fields: library {topic:"rules", name:"doodle"}.
- A line of your own is a path with `fillEnabled:false`, `stroke` and `strokeWidth`; trim draws it on. The line has an even width: layers have no pen or hatch fields.
- op `pen` {points, size, color} draws one tapered ink stroke, already filled (a draw-on does not travel along it). op `hatch` {x, y, width, height, angle, spacing, cross, color} draws parallel lines in a box for shading. Fields: library {topic:"rules", name:"pen"} and name:"hatch".
- `poses:{paths, every?, loop?, start?}` on a path layer draws it as 2 to 24 poses (the same mark, a little different each time), hand-animated: kino draws the in-betweens point by point and holds each drawing on twos (the layer gets `frameRate:12` when it has none). `every` (s, whole drawings) runs from pose to pose: 0.0833 swaps poses (a flicker), 0.25 draws two in-betweens (a wiggle). `loop` true cycles, `"pingpong"` goes back and forth, false plays once. Small loops only, not a character. Fields: library {topic:"rules", name:"poses"}.
- Few points a stroke, one doodle per subject, on a hit; people and faces come from footage (cut-out outline), not drawn by hand. check gives advice (never a gate) on `doodle_clutter` (over 2 drawn marks on screen together for 0.5 s).

```json
{"op":"add_layer","layerType":"path","name":"mark","properties":{"x":300,"y":200,"width":200,"height":200,"path":"M20 180 L100 20 L180 180 M50 120 L150 120","fillEnabled":false,"stroke":"#FFD166","strokeWidth":12}}
{"op":"add_animation","layer":"mark","preset":"trim","start":0.5,"duration":0.6}
{"op":"add_layer","layerType":"path","name":"ring","properties":{"doodle":{"kind":"circle","around":"mark","pad":16,"seed":3}},"animations":[{"preset":"trim","start":1.2,"duration":0.35}]}
{"op":"hatch","name":"shade","x":200,"y":120,"width":240,"height":240,"angle":45,"spacing":14,"color":"#2DD4BF"}
{"op":"add_layer","layerType":"path","name":"sway","properties":{"x":300,"y":600,"width":400,"height":80,"fillEnabled":false,"stroke":"#FFFFFF","strokeWidth":8,"poses":{"paths":["M0 40 C100 0 300 80 400 40","M0 40 C100 80 300 0 400 40"],"every":0.25,"loop":"pingpong"}}}
```

## Line art from footage

- `trace_image {layer:"<clip>", lines:true}` draws a clip's subject as line art: edges thinned to open one-pixel strokes inside its cut-out (cut_out first; without one it traces the whole frame and warns), one drawing every second frame, held until the next. The result is a path layer above the clip that follows its place and size, so stroke, strokeWidth and draw-on style it like any path. `detail` (0 to 1, default 0.5) keeps more edges; `frameRate` sets drawings a second. A person or face is drawn this way, from footage, not by a doodle.
