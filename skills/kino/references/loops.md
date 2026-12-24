# A film that loops: it starts again and nobody sees where

For a video that plays again and again by itself: on a website, in an app, as a GIF. To repeat one
layer inside a normal film, use [behaviors](behaviors.md); for one particle effect, [particles](particles.md).

## Plan the join first

- Write down the first picture in numbers: where each thing is, how far open, which color. That is the
  last picture too. The story leaves it and has a reason to come back: a lid falls shut, a clock hand comes round.
- Or nothing comes back and the world repeats: stairs, a street, a belt.
- Everything that repeats goes a whole number of times into the length. Count it for each thing. Stairs in
  two colors go 2 or 4 steps in a round, never 3: after 3 the colors have changed places.
- 2 to 5 s is enough. The length is a whole number of pictures: 2 s at 30 fps is 60.

## What comes back, and what does not

- A program that draws from `time` alone can come back (`paint`, `scatter`, `bend`, `solid`). Do not wrap the
  clock with `fract(time / round)`: the film ends there anyway, and the wrap hides a wrong count from the test.
- Noise that drifts does not come back. Let it go round in a circle:
  `let turn = time / round * 6.283185; fbm(uv * 5.0 + vec2f(cos(turn), sin(turn)) * 0.8)`.
- `step`, `fly` and `force` remember, so they never do. Neither does a clip. Start the clip 1 s into its file, and
  fade in that first second over the end. A round of 4 s, from a file of 5 s or more:

```json
{"tool":"edit","ops":[{"op":"update_scene","properties":{"duration":4}},{"op":"add_layer","layerType":"video","name":"street","start":0,"duration":4,"properties":{"src":"<clip>","x":0,"y":0,"width":1920,"height":1080,"mediaOffset":1}},{"op":"add_layer","layerType":"video","name":"street-again","start":3,"duration":1,"properties":{"src":"<clip>","x":0,"y":0,"width":1920,"height":1080,"mediaOffset":0},"animations":[{"preset":"preset-fade","start":3,"duration":0.95}]}]}
```

- Layers: `behavior:{loop:{mode:"cycle"}}` and `oscillate`, with a period that goes into the length.

## One program for the whole film

One rectangle the size of the picture, one [program](programs.md) on it. Here a ball falls down stairs that never end.

- One function gives every position (`now()`), the drawing only reads it. A shorter pause is then one number.
- Few and thick things. The one the film is about is large in every picture, and in the middle 60% of the
  width if the film is also shown in a tall window.
- `solid` brings sun, shadow and haze ([drawn-places](drawn-places.md)). Fast things need `//! shutter 0.5`.

```wgsl
//! sun -0.5 -1 -0.6 #fff1dc
//! shadow 0.9 0.15
//! far 5000
//! haze 4200
//! param round 0.5..20 = 2
//! param steps 1..8 = 2
struct Now { walk: f32, ball: vec3f }
// Every position in the film, from one clock.
fn now() -> Now {
  let walk = time / round * steps;
  let hop = fract(walk);
  return Now(walk, vec3f(walk * 300.0, walk * 150.0 - 640.0 * hop * (1.0 - hop) - 70.0, -20.0));
}
// From the picture to the stairs. The view is turned a little and walks along with the ball.
fn on_stairs(p: vec3f) -> vec3f {
  let q = p - vec3f(960.0, 620.0, 300.0);
  let side = rot(0.5) * q.xz;
  let tip = rot(-0.35) * vec2f(q.y, side.y);
  return vec3f(side.x + now().walk * 300.0, tip.x + now().walk * 150.0, tip.y);
}
fn stairs(q: vec3f) -> f32 {
  var d = 1e5;
  for (var k = -1; k <= 1; k++) {
    let id = floor(q.x / 300.0 + 0.5) + f32(k);
    d = min(d, block(q - vec3f(id * 300.0, id * 150.0 + 600.0, 0.0), vec3f(148.0, 600.0, 330.0), 6.0));
  }
  return d;
}
fn solid(p: vec3f) -> f32 {
  let q = on_stairs(p);
  return min(stairs(q) * 0.9, ball(q - now().ball, 70.0));
}
fn skin(p: vec3f, n: vec3f) -> vec4f {
  let q = on_stairs(p);
  if (ball(q - now().ball, 70.0) < 2.0) { return vec4f(0.86, 0.16, 0.10, 0.08); }
  let odd = fract(floor(q.x / 300.0 + 0.5) * 0.5) > 0.25;
  return vec4f(select(vec3f(0.92, 0.86, 0.74), vec3f(0.10, 0.34, 0.40), odd), 0.0);
}
fn sky(dir: vec3f) -> vec4f { return vec4f(mix(vec3f(0.96, 0.72, 0.46), vec3f(0.98, 0.88, 0.70), smoothstep(-0.4, 0.4, -dir.y)), 1.0); }
```

## Test the join

`check` never sees the last picture followed by the first. For a round of 2 s:

1. Make the scene 0.05 s longer (`update_scene {duration:2.05}`; a layer with its own end too). `check` then
   prints `first and last picture alike: 1`. Less means a wrong count: 3 steps in place of 2 give 0.5.
2. The number is rounded and misses a small thing. Draw the difference to one round earlier. Nothing is saved:

```json
{"tool":"look","mode":"variants","layer":"film","times":[2],"programs":[{"name":"join","params":{"gain":[4,8]},"count":2,"code":"//! history 3 every 1\n//! param gain 1..16 = 4\nfn paint(uv: vec2f) -> vec4f { return vec4f(abs(layer(uv).rgb - before(2.0, uv).rgb) * gain, 1.0); }"}]}
```

   All black: the join is right. What shows is what does not come back. `history` needs one picture more than
   the round has steps: `history 6 every 0.5` reaches 2.5 s back.
3. Set the length back to 2 s and play the film twice in a scene for testing:
   `add_sequence {properties:{name:"Twice"}, scenes:["Scene 1","Scene 1"]}`, then `check {scene:"Twice"}`. Now
   flashes on both sides of the join count together. `history {action:"restore", rev}` with the revision from
   before takes the scene away again (deleting one needs the person's yes).
4. `render`. For the still picture that stands in for the film take the second in which the idea is clearest,
   seldom 0: `render {format:"png", options:{time:1.2}}`.
