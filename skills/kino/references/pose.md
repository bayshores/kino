# pose: one drawn figure looks up, waves, walks

`pose` moves the parts of a single picture. You name points on it (pins), say which are joined
(bones), and say where some of them go. For drawn, animated and puppet figures: a cut-out character,
a path, a group of shapes, a word. The figure needs clear limbs: what the picture hides (a leg
behind a leg) is not there when it moves out.

## Pins and bones

1. Get the figure alone: `cut_out` a still or a clip frozen with `mediaFreeze` ([cutout](cutout.md)).
2. `look {mode:"zoom", layer}` and read each joint in **% of the layer's whole box**, not of the
   figure. Pin every joint a limb bends at, and its end: shoulder, knee, toe.
3. Bones go from the pin nearer the body to the one farther out, and keep their length. Moving the
   toe then bends the knee. **List the far side's limbs first, the near side's last**: later bones
   lie in front.
4. Pin a limb's root where the limb leaves the body. A shoulder pinned at the edge of the body pulls
   the body along.
5. `bend` says which way a knee points when the drawn limb is nearly straight. kino tells you when
   it guessed.

This llama (from an open film) made every example here. `F` is the far side, `N` the near side:

```json
{"op":"pose","layer":"Llama","shutter":0.4,
 "pins":{"hip":[25.8,62.5],"chest":[37.5,61.1],"neck":[40.6,55.6],"head":[44.5,40.3],"nose":[51.2,39.6],
  "hipF":[28.8,66.9],"hockF":[26.4,75],"footF":[26.4,84.4],"shF":[39.1,66.7],"kneeF":[38.5,76.4],"toeF":[38.8,85.6],
  "hipN":[24.8,65.3],"hockN":[21.9,74.3],"footN":[22,85.6],"shN":[36.3,66.7],"kneeN":[35.8,76.4],"toeN":[35.5,86.1]},
 "bones":[["hip","hipF"],["hipF","hockF"],["hockF","footF"],["chest","shF"],["shF","kneeF"],["kneeF","toeF"],
  ["hip","chest"],["chest","neck"],["neck","head"],["head","nose"],
  ["hip","hipN"],["hipN","hockN"],["hockN","footN"],["chest","shN"],["shN","kneeN"],["kneeN","toeN"]],
 "bend":{"kneeF":"right","kneeN":"right","hockF":"left","hockN":"left"}}
```

## Look up

`turn` alone turns a joint with all that hangs on it, in degrees from the drawing. Spread it over two
joints. The next `pose` op adds a move; what it does not name stays.

```json
{"op":"pose","layer":"Llama","start":0.6,"duration":0.7,"to":{"neck":{"turn":-10},"head":{"turn":-28}}}
```

## Wave

Raise the limb, let the body answer a little, then loop two poses `until` a time, then `"rest"`.
Name every pin you moved in the rest.

```json
{"op":"pose","layer":"Llama","moves":[
 {"start":2,"duration":0.5,"to":{"toeN":[44,66],"hip":{"by":[-0.6,0.6]},"neck":{"turn":0},"head":{"turn":-6}}},
 {"start":2.6,"duration":0.45,"until":4.4,"loop":true,"poses":[{"toeN":[46.5,61]},{"toeN":[43,66]}]},
 {"start":4.5,"duration":0.6,"to":{"toeN":"rest","kneeN":"rest","hip":"rest","neck":"rest","head":"rest"}}]}
```

## Walk

One cycle is eight poses (two legs: the next part). A foot takes these steps, `by` in % of the box, for a figure that faces
right and fills a third of the box: `[3,0] [1.8,0] [0.6,0] [-0.6,0] [-1.8,0] [-3,0] [-1.2,-3.2]
[1.9,-2.8]`. Six on the ground at even steps, two in the air.

- Each foot starts somewhere else in that list. Two legs: 0 and 4. Four legs: near hind 0, near front
  2, far hind 4, far front 6 (pose `i` gives that foot step `i - 0, 2, 4, 6`, round the eight).
- Let `hip` and `chest` go up and down by about 0.5 twice a cycle, and nod the head a few degrees.

```json
{"op":"pose","layer":"Llama","start":5.4,"duration":1.1,"loop":true,"poses":[
 {"footN":{"by":[3,0]},"toeN":{"by":[-1.2,-3.2]},"footF":{"by":[-1.8,0]},"toeF":{"by":[0.6,0]},"head":{"turn":-4}},
 {"footN":{"by":[1.8,0]},"toeN":{"by":[1.9,-2.8]},"footF":{"by":[-3,0]},"toeF":{"by":[-0.6,0]},"hip":{"by":[0,0.5]}}]}
```

(two of the eight; write all eight.) Then move the layer so that the feet do not slide:
**speed = 0.012 x drawn box width / (cycle / 8)**, here 170 px a second. Go on from where the layer
is (`inspect` tells its x, which `stand` changed), with linear easing:

```json
{"op":"add_animation","layer":"Llama","start":5.4,"duration":4.6,"easing":"linear","from":{"x":-136},"to":{"x":644}}
```

## Walk on two legs

For a figure that faces right. Pin hip, knee, ankle, toe, shoulder, elbow and hand; both knees `bend`
"right", the way it walks. `R` is a quarter of the leg's length in % of the box's width; `x` counts
from under the hip. Give the ankle a place, `{"at":[hip x + x, drawn y + y],"turn":t}`, not `by`.

| pose | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 |
|---|---|---|---|---|---|---|---|---|
| ankle x, in R | 1 | 0.5 | 0 | -0.5 | -0.82 | -0.55 | 0.1 | 0.8 |
| ankle y, in % | 0 | 0 | 0 | 0 | -0.6 | -4 | -3.5 | -1.6 |
| ankle turn | -12 | 0 | 0 | 0 | 20 | 38 | 14 | -8 |
| shoulder turn | 15 | 12 | 3 | -8 | -15 | -12 | -3 | 8 |
| hip `by` y, in % | 0.9 | 1.2 | 0.4 | 0.1 | 0.9 | 1.2 | 0.4 | 0.1 |

- The other leg and arm take the column four poses later. The elbow turns a third of its shoulder.
- Facing left: `x` and every turn change sign, the knees bend "left", the layer moves left.
- Turns count from the drawing: take an arm drawn forward back by that angle in every pose.
- Layer speed = **0.5 x R / 100 x drawn box width / (cycle / 8)**. A calm cycle is 1.1 s.
- Take a still with the legs apart: a far thigh the picture hides leaves an open shin when it goes ahead.

## Then look

- `look {mode:"frames"}` at eight times of the cycle and one per move. A knee that points the wrong
  way needs `bend`; a foot that stops short is farther away than its leg is long.
- `stand` the figure on a floor ([places](places.md)): shadow and reflection move with the legs.
- `shutter` blurs fast limbs and nearly doubles the render time of a scene like this one: 0 while
  you work, 0.4 at the end.
- A move with the same start and pin replaces the earlier one. `remove:true` gives the picture back.
