# Subject cut-out

## Subject cut-out

- `cut_out` finds the subject of a video or image layer on this Mac (Apple Vision; nothing is uploaded) and adds a soundless copy right above it (or above `above`) that stays exactly over it, named `<layer>-<output>` or `name`. Every field, default and receipt field: `library {topic:"rules", name:"cutout"}`.
- `output`: `"subject"` (default), `"silhouette"` (its shape in `color`), `"outline"` (a path on its edge) `"matte"` (for `create_mask`) or `"background"` (the clip without its subject). `grow` and `feather` widen and soften the shape. `points` picks what to cut out: see Point at it.
- All outputs share one cleaned edge (`refine`, `fillHoles`, `openEdges`; a clip's edge drops still background near it); a frame where Vision lost the subject takes the nearest good shape.
- Small holes are closed, real openings stay open and scraps of the background are dropped. The receipt says what was `mended` and what `may look wrong`, with seconds and [x, y] in %: look there, then mend it in place: `cut_out {layer:"clip", drop:[{point:[55,71], from:0.8, to:1.4}], keep:[[30,20,10,12]]}` (a point takes the piece or hole there, a box all in it; send every mark again each time).
- Keep the `"subject"` engine for a silhouette or a dark figure: `"person"` can leave the body half see-through, and the receipt's `note` says so. `cut_out {layer, engine:"person"|"subject"}` on a layer with a cut-out of the other engine replaces it in the same call (same place, ID and name); the receipt's `cutout.replaced` says so.
- A drawn character is cut out by the `"drawn"` engine, which keeps to its line, hair and thin props: `"auto"` picks it for a drawn clip or picture (macOS 14+; two models, 208 MB, fetched once: send the same call again). If a drawing was taken for footage, ask for it: `cut_out {layer, engine:"drawn"}`; if footage was taken for a drawing, `engine:"subject"`. `points`, `keep` and `drop` work with it too.
- `cut_out {layer, at?, dur?|until?}`: the copy shows only in that span (its own Show and Hide); the receipt's `cutout.shows` [from, to] always prints it. The copy uses its clip's marks in `crop_no_subject`. On a clip, only the part the copy plays (and 0.5 s each side) is cut out; the file keeps the clip's length and timing, empty outside it. An edit that makes the copy play more (a longer span, a slip, a speed) cuts that part out by itself.
- A clip that cuts to another shot: only the shot the figure is in (where `time` points, else the first the copy plays) is cut out and the copy is empty in the others. The receipt gives the seconds and the `cut_out {at, until}` for the next shot. `engine:"person"` cuts out the people of every shot.
- macOS 14+ (`"person"`, people only, on 13); elsewhere refused (`CUTOUT_ENGINE_UNAVAILABLE`): mask with a shape. An old helper: `xcrun swiftc -O -o .local/macos-tools/helpers/kino-cutout crates/kino-platform/swift/kino-cutout.swift`.
- About 1.5 s per second of 1080p (a drawn character: about 9 s). Over 50 s it keeps going: the edit's other ops save and the receipt's `deferred` lists the ops left out, with the `next:` that resends them (`cached:true`); a cut_out sent alone answers `CUTOUT_RUNNING`. The receipt's `subject` gives its box and the `room` beside it (scene px) to place type without a look.
- Cut-outs get `allowOverlap`; `type_covered` warns when one hides most of a title.
- `frame` on the layer carries its cut-outs in the camera group, with every layer stacked between them, so the subject never shows twice.
- A subject cut off by the frame reaches the border (openEdges "extend", default) only where it already reaches within 8 px of it at 1080p: a hair tip ending further in stays where it ends. edge "auto" is crisp on video drawn on 2s/3s, else soft: cut_out {layer:"clip", edge:"crisp"}
- A `cut_out` receipt with no `frames` gives `gaps` {lost: [[from, to]] scene seconds, found: [from, to]} (`found` may be absent): put a move on it with `at:found[0]`, `dur:found[1]-found[0]`.
- Changing a clip's `mediaSpeed`, `mediaOffset`, `mediaStart` or `mediaDuration` retimes its cut-out copies and their `subjectPath` too: do not delete and remake them.

### Point at it

`points` keeps only what you point at, in % of the clip's own picture (`look {mode:"source", layer:"clip", t:1}` shows the grid; `crop:[40,35,30,20]` shows that part large, for small things). A spot is the whole person or thing under it; `part:true` is only that piece (a shirt, a hand). Several spots are one selection; `exclude` takes away. Look at the result in color, correct it, look again:

```json
{"op":"cut_out","layer":"clip","points":[[60,46]],"output":"silhouette","color":"#50ff50","name":"pick"}
{"op":"update_layer","layer":"pick","properties":{"opacity":0.5}}
```

A hand is missing at 2.4 s and a neighbour's sleeve is in: send every spot again with the new ones and the same `name`, and the correction holds from there, forward and back:

```json
{"op":"cut_out","layer":"clip","points":[[60,46],{"point":[56,48],"at":2.4,"part":true}],"exclude":[{"point":[52,40],"at":2.4}],"output":"silhouette","color":"#50ff50","name":"pick"}
```

Then use the same spots for the outputs you need (they are kept, so it is quick). `at` is a second of the file. The receipt's `picked` `lost`/`weak` spans say where to look. The first use fetches 55 MB (macOS 15); without it only whole objects at `time` can be picked.

### Title behind the subject

The title goes between the clip and its cut-out (`type-behind`: keep it for 1 to 3 key beats; `technique_repeat` warns from the 4th):

```json
{"op":"add_layer","layerType":"video","name":"runner","properties":{"src":"/api/media/<runner>.mp4","x":0,"y":0,"width":1920,"height":1080}}
{"op":"add_layer","layerType":"text","name":"title","properties":{"text":"RUN","x":260,"y":300,"width":1400,"height":480,"fontSize":400,"fontWeight":900,"fill":"#ffffff","textAlign":"center"}}
{"op":"cut_out","layer":"runner","above":"title"}
```

`behind:"title"` does this in one call (the text moves right above the clip). The clip's people scan picks the engine: few people, subject; else person, then subject; `engine` overrides it. Type that must read whole goes beside the subject: `place` it in a slot on the free side (lettering reference). A title set between a clip and its cut-out is never covered by a later clip.

### Outline or glow

A grown silhouette under the subject is an outline; a grown, feathered one is a glow:

```json
{"op":"add_layer","layerType":"video","name":"dancer","properties":{"src":"/api/media/<dancer>.mp4","x":0,"y":0,"width":1920,"height":1080}}
{"op":"cut_out","layer":"dancer","output":"silhouette","grow":30,"feather":24,"color":"#ffd166","name":"glow"}
{"op":"cut_out","layer":"dancer","output":"silhouette","grow":8,"color":"#ffffff","name":"outline","above":"glow"}
{"op":"cut_out","layer":"dancer","above":"outline"}
```

A subject cut_out leaves the clip's glow on the clip, so it shines behind the subject. To bloom the subject too, add a glow to the cut-out layer.

### New or blurred background

Blur the clip under its subject, or put a backdrop between them (the clip stays below it and keeps its sound):

```json
{"op":"add_layer","layerType":"video","name":"talk","properties":{"src":"/api/media/<talk>.mp4","x":0,"y":0,"width":1920,"height":1080}}
{"op":"cut_out","layer":"talk"}
{"op":"update_layer","layer":"talk","properties":{"blur":30}}
```

```json
{"op":"add_layer","layerType":"video","name":"guest","properties":{"src":"/api/media/<guest>.mp4","x":0,"y":0,"width":1920,"height":1080}}
{"op":"add_layer","layerType":"rectangle","name":"backdrop","properties":{"x":0,"y":0,"width":1920,"height":1080,"fill":"#14213d"}}
{"op":"cut_out","layer":"guest","above":"backdrop"}
```

### Free the subject from its shot

`output:"background"` fills what the subject hid: from the other frames of the shot where they show it, and the rest is painted once by a local model and carried along (the first use fetches 208 MB). About 10 to 20 s for a 3 s clip at 1080p. With the subject cut out over it, the subject can grow, lean, leave late, repeat or fly through a word while its world stays whole:

```json
{"op":"add_layer","layerType":"video","name":"jump","properties":{"src":"/api/media/<jump>.mp4","x":0,"y":0,"width":1920,"height":1080}}
{"op":"cut_out","layer":"jump","output":"background"}
{"op":"cut_out","layer":"jump","name":"jumper"}
{"op":"add_animation","layer":"jumper","animation":{"kind":"custom","start":0.4,"duration":0.5,"easing":"ease-in-out","from":{"scaleX":1,"scaleY":1},"to":{"scaleX":1.6,"scaleY":1.6}}}
```

The receipt says how much is real background and where the fill may show: look there. A shadow stays unless `keep` takes it: `keep:[{box:[x, y, w, h]}]`. Best on drawn or steady shots where the subject moves; a subject that fills the picture leaves only paint.

### A matte for masks

A layer masked by the matte shows only inside the subject (a double exposure):

```json
{"op":"add_layer","layerType":"image","name":"portrait","properties":{"src":"/api/media/<portrait>.png","x":0,"y":0,"width":1920,"height":1080}}
{"op":"cut_out","layer":"portrait","output":"matte"}
{"op":"add_layer","layerType":"video","name":"city","properties":{"src":"/api/media/<city>.mp4","x":0,"y":0,"width":1920,"height":1080,"opacity":0.8}}
{"op":"create_mask","layers":["portrait-matte","city"],"maskLayerId":"portrait-matte","name":"double exposure"}
```

Any mask takes `maskInvert:true` (show only outside it) and `maskMode:"alpha"` (cut by a picture's transparency, so a `"subject"` cut-out or a logo PNG works as the mask); feather is the mask's `blur`, strength its `opacity`. Fields: `library {topic:"op", name:"create_mask"}`.

## Clear a flat background

A piece of an app screenshot (a tile, a logo, a settings row) keeps the app's background as an opaque box. `cut_out {layer, engine:"color"}` clears it in the image layer itself (no new layer): the border's most common color, or `color:"#rrggbb"`, becomes transparency, with smooth anti-aliased edges. Colors near the background go partly see-through; `keepInside:true` clears only the background joined to the edge, so a card's fill and details stay opaque (for tiles and cards, not loose text: letter holes would stay). The receipt's `cutout` gives `cleared`, `clear` and `partial`.

```json
{"op":"add_layer","layerType":"image","name":"tile","properties":{"src":"/api/media/<tile>.png","x":760,"y":340,"width":400,"height":400}}
{"op":"cut_out","layer":"tile","engine":"color","keepInside":true}
```

## Follow an object

`track` follows one object through a video layer on this Mac (Apple Vision, no download). Give `at` (a second of the file) and `point` [x, y] or `box` [x, y, w, h] in % of the source frame: `look {mode:"source", layer, t}` shows that frame with a % grid. It runs forward and back through the part of the file the layer plays and keeps the path as a scene track. `pin` makes any layer follow it: its center on the track's center plus `offset` (scene pixels), and `scale:true` grows it with the object. The receipt's `track.confidence` and `note` say where Vision was unsure (under 0.5); there the pinned layer holds its last good place and check `track_lost` names the seconds. A track made again under the same name moves its pins too; `pin {to:null}` lets go. A program or a sound reads the path by the track's name: [data-lists](data-lists.md).

```json
{"op":"add_layer","layerType":"video","name":"walk","properties":{"src":"/api/media/<walk>.mp4","x":0,"y":0,"width":1920,"height":1080}}
{"op":"track","layer":"walk","at":1,"point":[50,40],"name":"phone"}
{"op":"add_layer","layerType":"text","name":"label","properties":{"text":"Acme","fontSize":48,"fill":"#ffffff"}}
{"op":"pin","layer":"label","to":"phone","offset":[0,-120]}
```

### Lay a layer on the ground, a wall or a sign

`track` with `surface` [x, y], one spot on flat ground, a road or a wall, or with `corners`, the four corners of a flat rectangle (sign, screen, door, page; top left first, clockwise), follows the surface itself in perspective: up to 30 s, a few seconds of work. What you `pin` to it lies on it as if painted there while the camera moves. Its size, `offset`, rotation and moves run along the surface, so a word can slide down the road or a drawn crack can grow across the wall; `fill:true` stretches a layer to the corners. A layer with a paint program works too. Put the `cut_out` of whoever walks there above it, and use `blendMode` `multiply` or `overlay` for paint that keeps the ground's own texture. Pick a frame where the surface is large and clear, and look at the first, middle and last second: a plain surface slides, and one that leaves the picture leaves its layer hanging (`track_lost`), so end the layer there.

```json
{"op":"track","layer":"walk","at":1,"surface":[48,80],"name":"road"}
{"op":"pin","layer":"label","to":"road","offset":[0,40]}
```

### Stand a layer or a 3D model in the shot

`track` with `camera:true` finds how the real camera moved, so things can stand anywhere in the filmed place, not only on one surface. It takes nothing else: no spot, no second. Then `pin` with `spot` [x, y], in % of the source frame (`look {mode:"source"}` shows a grid).

```json
{"op":"track","layer":"walk","camera":true,"name":"street"}
{"op":"pin","layer":"label","to":"street","spot":[62,81]}
```

- The layer stands with its foot on the spot, upright, as big as it is there and then. `lies:true` lays it on the ground or wall at that spot. `offset` and its own moves run along it. `at` is the second of the scene in which you read the spot (default: when the clip starts).
- **A 3D model:** pin a script layer as big as the scene. It keeps its place and gets `frame.camera`: in its draw function `camera.projectionMatrix.fromArray(frame.camera)`, with the three.js camera left at 0. Your 0 is the spot, x right, y up, z toward the viewer, in scene pixels, so a model 300 high looks 300 px tall there ([script-3d](script-3d.md)).
- **Which one:** something that moves by itself: `point`. One flat thing the layer is part of: `surface` or `corners`. Several layers in one place, something upright, or 3D: `camera`.
- The receipt says how far off the camera is. Under 1 px is good. It refuses a camera that only turns, a cut or a zoom, and says what to do: split the layer and track the calmer part, or use `surface`.
- Up is found from the ground or floor in the shot, also when the camera looks down at it by up to 50 degrees. Filmed from straight above, things lean: use `lies:true` there.
- Several 3D things in one place: draw them in one script layer. More than three script layers at once make a render slow.
- Pick the foot on something with detail (gravel, a crack, an edge). Look at the first, middle and last second. Whoever walks in front needs their `cut_out` above the layer.
- Up to 30 s, one or two seconds of work for a second of film. Tracked again under its name, its pins are placed again.

## Steady shaky footage

`stabilize` steadies a handheld or walking clip on this Mac (Apple Vision measures the camera motion on the background, with people left out; files up to 1080p; a few seconds per second of 1080p). The camera path is smoothed over `smooth` seconds (default 1; more is steadier, less keeps quick moves) and one fixed `zoom` crops the whole clip so no edge shows: the least that works, at most 1.15, unless you give it. The layer then plays the steadied copy, sound unchanged. The receipt gives `src`, `zoom` and `jerk` {before, after} {mean, worst} (background frame-to-frame jerk, px at 1080p). If the copy's worst jerk is higher than the file's, the layer keeps its file and the receipt says `kept:"original"`. Stabilize before `track`, so the track follows the steady picture.

```json
{"op":"add_layer","layerType":"video","name":"walk","properties":{"src":"/api/media/<walk>.mp4"}}
{"op":"stabilize","layer":"walk","smooth":1}
```
