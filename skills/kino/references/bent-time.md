# Bent time

`bend_time` changes how fast the motion of a whole scene runs: it freezes, slows, runs back or shows
an instant again. Cameras and sound go on. So a camera can go around something that hangs in the
air, and a hit can come back from another side.

- Everything drawn follows: animations, show and hide, programs with their physics, trails and
  history, clips, nested scenes, and layers you add later. Motion blur follows the speed: none while frozen.
- `at` is a second of the scene, `"cue:drop"` or `"f12"`. Moves go in order.
- `speed` 0 freezes, 0.1 is slow motion, 1 is as written, -1 runs back. `over` is how long it takes to
  get there: 0 stops dead, 0.2 brakes.
- `to` jumps to that second of the motion as written, at `speed` (1 if left out). Cut to another
  camera at the same time, or the jump looks like a mistake.
- `catch_up:true` with `over` runs faster until the motion is in step with the scene again. Without it
  the motion stays late, and its last seconds never show: the receipt says how many.
- `keep:["title"]` leaves layers as written (captions, logos). `only:["glass"]` bends just those.
- One bend for a scene: run it again to replace it, `remove:true` takes it off.

## Write the motion first

Build and look at the motion as it is, then bend it. Animations keep their written seconds, so a
move that starts at 2 is still at 2 of the motion. `to` counts in those seconds too.

One instant, three times from three cameras:

```json
{"op":"set_cue","name":"hit","time":1.2}
{"op":"bend_time","moves":[{"at":1.35,"speed":0,"over":0.15},{"at":3.6,"to":0.9},{"at":4.2,"speed":0.15,"over":0.2}]}
{"op":"shoot","shots":[{"at":0,"eye":[960,540,-1500],"look":[960,540,0]},{"at":1.35,"eye":[960,540,-1300],"look":[960,540,0],"to":{"orbit":110,"rise":-200}},{"at":3.6,"eye":[300,900,-700],"look":[960,540,0],"lens":70,"to":{"push":0.3}}]}
```

- Sound: the file of a clip plays on while its picture stands still. For a sound that follows the
  picture, write one with `make_sound` or place a hit where the instant shows again.
- A frozen stretch needs something that moves: the camera, a layer in `keep`, light in a kept layer.
- One layer's clip at another speed is `speed` on that layer ([media](media.md)). An older moment
  inside one picture is `before` in a program ([programs-more](programs-more.md)).
