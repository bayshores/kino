# Fire, smoke and explosions

Three effects draw gas with real depth: `explosion`, `fire` and `smoke`. An explosion is worked out
as moving gas over solid ground: it swells, rolls along the ground, rises and thins out.
Each fills its layer's box, so the box is the size. The middle of its bottom edge is where it burns.

```json
{"op":"add_layer","layerType":"rectangle","name":"blast","properties":{"x":660,"y":240,"width":600,"height":600,"fillEnabled":false,"strokeWidth":0},"animations":[{"effect":"explosion","start":1,"duration":4}]}
```

- **explosion** plays once over its `duration`: a flash, a fireball for about the first quarter, then
  smoke that rises and thins out. A long one looks big and far away (4 to 6 s), a short one small and
  near (1 to 2 s). `strength` (how bright), `smoke` (0 is almost only fire), `debris` (hot bits
  thrown out), `color` and `smokeColor`.
- **fire** burns from the bottom edge: `width`, `height`, `wind` (-1 left to 1 right), `speed`,
  `strength`, `smoke`, `color`. It catches in `grow` seconds and dies in the last `fade` seconds.
- **smoke** rises as a column: `thickness`, `width`, `wind`, `speed`, `color` (light gray is steam),
  `grow`, `fade`.
- `light` (0 to 2, on fire and explosions) is how much they light the picture under them. It reaches
  outside the box and follows the fire. Put the layer above all it should light, in the same group.
- `lightFrom` (degrees, on explosions and smoke) is where the light of the place comes from: 0 behind
  the viewer, 90 the right, -90 the left, 180 behind the smoke. Read it off the shadows in the shot;
  from the side or behind, smoke shows the most shape. Its color and brightness come from the picture
  under it, and an explosion's smoke shades the ground.
- `horizon` (% of the picture's height from its top) is where the shot's horizon is: the level of the
  camera, where lines on the floor meet. Set it on every filmed place without a tracked camera, or
  a fire seen from above looks like a flat card. 0 is not set.
- `frontStands` (% of the picture's height) is where the `front` layer meets the floor. Set it when
  that layer leaves the floor: a barrel in the air is still as near as the place it stood on.
- Use the normal blend and a box about as wide as it is high. `seed` gives another shape: use a
  different one for each. Any fire can be `"color":"#4AA8FF"` for magic.

## In filmed footage

Track the camera, then stand the box on a spot.

```json
{"op":"track","layer":"clip","camera":true,"name":"place"}
{"op":"pin","layer":"blast","to":"place","spot":[62,81]}
```

Name what stands in front of it: one `cut_out` ([cutout](cutout.md)) of all those things, hidden, as `front`.
The fire goes behind them, still lights them, and rolls over them where it comes nearer than they stand:

```json
{"op":"cut_out","layer":"clip","name":"things","points":[[53,58],[64,60]]}
{"op":"update_layer","layer":"things","properties":{"visible":false}}
{"op":"add_animation","layer":"blast","effect":"explosion","start":1,"duration":4,"inputs":{"front":"things"}}
```

Each thing counts as standing where its shape ends below. Leave out a thing whose foot is hidden by
another one: it would count as standing where that one does. Look at the first ten frames large.

It stays on its spot, and the camera sees its other sides as it walks around. Keep the box small enough
that the camera stays outside it. To sell a big one: `embers` on the add blend over it, a short camera shake at its start, and a `sparks`
burst. Scenes made for reduced motion show one still picture of each.
