# A place you build: floor, walls, and somebody in it

Cut a character out of its shot and stand it in a place you drew: a hall, a street, a stage, the
inside of a machine. A `camera` layer looks into it and moves, so near things pass far ones, words
lie on the road or run along a wall, and each figure leaves its shadow and reflection on the floor.
Each shot can have its own place and its own camera, timed with `start` and `duration`.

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
{"op":"add_animation","layer":"eye","start":0,"duration":2,"from":{"x":-300,"z":-500,"rotateY":10},"to":{"x":120,"z":600,"rotateY":-6},"easing":"ease-out"}
```

## Where things are

- Scene pixels in every direction, true to size at `z` 0. `z` grows away from the eye. The eye is in
  front of `z` 0 by its focal distance: 935 px at 60 degrees for a 1080 px high scene, 2436 at 25.
- `near` of a side should lie behind the eye's farthest place back, or its edge comes into view when
  the camera backs off. `far` ends at a back wall, or far enough that its end is a thin line.
- The camera's `x`, `y`, `z` move the eye; `rotateY` looks left and right, `rotateX` up and down.
- What is drawn over what follows from where things stand. In one plane the later layer is on top.
- Give a title `flat:true` to keep it on the picture, not in the place.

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

Look at the first, middle and last moment of every camera move: edges of the place, feet, and
whether a figure fills the lens by accident.
