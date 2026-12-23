# A place you build: floor, walls, and somebody in it

Cut a character out of its shot and stand it in a place you drew: a hall, a street, a stage, the
inside of a machine. A `camera` layer looks into it and moves, so near things pass far ones, words
lie on the road or run along a wall, and each figure leaves its shadow and reflection on the floor.
Each shot can have its own place and its own camera, timed with `start` and `duration`.
For a place with real shapes (rocks, arches, hills, towers, sunbeams), one program draws it all:
[drawn-places](drawn-places.md). Everything here about the camera and `stand` holds there too.

## Order of work, in one edit

1. `add_layer` a `camera` for the shot. `fovDeg` 25 is a long lens and flat, 60 wide and deep.
2. `add_side` the floor, then what else the place has. Two sides can be enough.
3. A program on each side is its look ([programs](programs.md)): `uv.y` 0 is the far edge of a floor
   or ceiling, the top of a wall; `uv.x` 0 is the near end of a left or right wall. Hard edges and
   far patterns are smoothed for you: write plain `step` and `floor`.
4. `cut_out` the figure ([cutout](cutout.md)), hide the clip it came from, `stand` the cut-out.
5. Move the camera, not the figure: `add_animation {layer:"eye", from:{...}, to:{...}}`.

```json
{"op":"add_layer","layerType":"camera","name":"eye","start":0,"duration":2,"properties":{"camera":{"fovDeg":55}}}
{"op":"add_side","side":"floor","at":940,"near":-2500,"far":6000,"width":2400,"name":"ground","fill":"#20304a","start":0,"duration":2}
{"op":"add_side","side":"left","at":-240,"near":-2500,"far":6000,"bottom":940,"tall":1600,"name":"wall","fill":"#b5402e","start":0,"duration":2}
{"op":"cut_out","layer":"clip","name":"runner"}
{"op":"update_layer","layer":"clip","properties":{"visible":false}}
{"op":"stand","layer":"runner","on":"ground","at":[960,300],"tall":700}
{"op":"add_animation","layer":"eye","start":0,"duration":2,"from":{"x":-300,"z":-500,"panDeg":10},"to":{"x":120,"z":600,"panDeg":-6},"easing":"ease-out"}
```

## Where things are

- Scene pixels in every direction, true to size at `z` 0. `z` grows away from the eye. The eye is in
  front of `z` 0 by its focal distance: 935 px at 60 degrees for a 1080 px high scene, 2436 at 25.
- `near` of a side should lie behind the eye's farthest place back, or its edge comes into view when
  the camera backs off. `far` ends at a back wall, or far enough that its end is a thin line.
- The camera's `x`, `y`, `z` move the eye. It turns where it is: `panDeg` more than 0 looks right,
  `tiltDeg` up, `rollDeg` leans. `rotateX` and `rotateY` turn it like a layer turned the same.
- `fly_to {layer, start, duration}` works all of that out: the camera ends straight in front of that
  layer, however it is turned, with the layer filling the frame (`fill` 0.5: half as large).
- It goes there in a straight line and turns evenly. `path:"track"` keeps the camera on what it looks at
  (it swings when that is close or straight below), `path:"arc"` goes around it. The receipt lists the eye,
  the turn and where the target is in the frame at four moments: read it before rendering.
- `fly_to {eye:[x, y, z], via:[[x, y, z], ...], look:[x, y, z]}` flies one smooth curve through the
  `via` points to `eye`, looking at `look`, at `layer`, or `"ahead"`. Give a start pose first with
  `duration` 0. The receipt says when the way goes through something solid of a drawn place.
  A `rollDeg` animation of the camera's own keeps running through such a flight. A flight to a
  layer sets the roll too, and the receipt names what it replaces.
- Do not film a place from its front only. `look {mode:"variants", cameras:true, t:3}` draws it from many
  random spots, near and far, low and overhead, on wide and long lenses, and shows the 11 most different.
  Again with the same `t` gives 11 others; `cameras:{at:[[x, y, z]]}` films around a point.
- `shoot` cuts between spots, a camera for each shot. `spot` "S3" is of the newest sheet, "2/S3" of sheet 2;
  `eye` and `look` give your own. `to` moves the camera until the next cut: another spot, or `push` (0.3:
  30% nearer), `orbit` (degrees around what it looks at), `rise` and `slide` in pixels.
- `bend_time` holds, slows or replays the motion while these cameras go on: [bent-time](bent-time.md).
- `focus_on {layer, start, duration, fstop}` keeps that layer sharp and blurs what is nearer or
  farther. It follows the camera's and the layer's moves, so set those first. A second one at a later
  `start` pulls the focus over to something else: `{"op":"focus_on","at":[960,500,3000],"start":2,"duration":0.8}`.
- What is drawn over what follows from where things stand. In one plane the later layer is on top.
- Give a title `flat:true` to keep it on the picture, not in the place.

```json
{"op":"shoot","shots":[{"at":0,"eye":[960,300,-900],"look":[960,540,600],"lens":35,"to":{"push":0.2}},{"at":1.5,"eye":[200,800,-200],"look":[960,540,600],"lens":70}]}
```

## Words in the place

`add_side` with `layer` lays a text, picture or clip onto a side: on the road, up a wall, as a
backdrop. Put it 2 px off the side it lies on.

```json
{"op":"add_layer","layerType":"text","name":"word","properties":{"text":"RUN","fontSize":600,"width":1600,"height":760,"fill":"#ffd98a"}}
{"op":"add_side","side":"floor","layer":"word","at":938,"near":800,"far":1700,"width":1600}
```

## Figures

- Take a shot that shows the whole figure. The receipt says when the clip cuts it off at an edge.
- `duplicate_layers` and one `stand` for each copy makes a crowd: different `at` depths, and offset
  `mediaStart` so they do not move as one.
- `fall` turns the shadow: the same for every figure in one place, away from its brightest light.
- `mirror` 0.2 is a polished floor, 0.6 still water; `mirrorBlur` softens it with height.
- `stand` sets where the feet are now. An animation of the figure's own `x`, `y`, `z` or `scale` moves them.
- A figure lit for noon looks pasted into night: grade it with the place (`color_match`, a program).

## A place inside a place

A scene with a camera keeps it when you use it in another scene. A whole moving street can play on
a wall, in a window, a phone or a letter-sized card, still in perspective, while the outer camera
moves past it or into it.

```json
{"op":"create_component","scene":"street"}
{"op":"insert_component","scene":"gallery","component":"street","properties":{"name":"screen","componentStart":0.5,"x":-600,"y":0,"z":900,"rotateY":60}}
```

- Fly into it: `fly_to {layer:"screen", start:1, duration:1.5}`, then cut to that scene at the same
  moment of its time. The two pictures are the same, so the cut does not show. The other way round,
  start in the scene and back out of its screen: `fly_to` with `duration` 0, then a move away.
- `componentStart` differs per copy: five screens can show five moments of one shot.

Look at the first, middle and last moment of every camera move: edges of the place, feet, and
whether a figure fills the lens by accident.
