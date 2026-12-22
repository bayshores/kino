# Inside a shot: light it, fill it, fly through it

`depth {layer}` works out how far away everything in a clip or a picture is. Programs on that layer
([programs](programs.md)) then work in the space of the shot, not on its surface: a lamp behind a
wall, fog between two people, a word standing in the street, a camera that moves through one photo.

It runs on this computer (one 50 MB model fetched once, then about 30 ms a frame), reads files up to
1080p, 60 s a call, and only the part the layer plays. Put it before the program in the same edit;
run it again when the layer plays another part. It works on photos, paintings and frames you drew.
The receipt lists the depth at fifteen places: choose where a lamp or a word stands from those.

- `depth(uv)`: 0 the nearest thing in the shot, 1 the farthest.
- `facing(uv)`: which way the surface there looks (x right, y down, z to the viewer).
- `lamp(uv, at, reach)`: how much light 0..1 a lamp gives there. `at` is its place: x and y in uv, z
  its depth; `reach` in heights of the layer. Near things block it and throw shadows.
- `space_at(uv, deep)`: for `bend`: the point's place when the shot is a space `deep` heights long.
- `space_color(uv)`: its `paint`. With `//! copies 2` it tears near things free and fills in what
  they hid. A side that touches the canvas's edge goes on past it, mirrored, so read `lamp` and the
  others there at `space_uv(uv)`.

## A light that was never there

Take the shot's own light down first, then add yours. Move `at` with something that happens: a
lantern carried past, a bell that glows, a word that burns.

```json
{"op":"depth","layer":"clip"}
{"op":"add_animation","layer":"clip","effect":"program","name":"lantern","start":0,"duration":3,"code":"<WGSL below>"}
```

```wgsl
fn paint(uv: vec2f) -> vec4f {
  let c = layer(uv);
  let x = mix(0.2, 0.7, progress);
  let at = vec3f(x, 0.55, -0.1); // in front of a face that is 0.15 deep
  let light = lamp(uv, at, 0.9);
  return vec4f(c.rgb * (vec3f(0.1, 0.12, 0.2) + vec3f(4.0, 2.2, 1.0) * light), c.a);
}
```

A lamp lights what faces it: about 0.2 nearer than a face lights its front, the same depth only its
edge, farther only the room behind. `lamp` gives light only: draw the flame yourself, hidden where something is nearer than it is
(`step(at.z, depth(uv) + 0.02)`).

## Something standing in the shot

A `visible:false` text layer as the input `words` stands 0.6 deep: what is nearer passes in front.

```json
{"op":"add_layer","layerType":"text","name":"sign","properties":{"text":"RUN","fontSize":420,"x":460,"y":300,"width":1000,"height":480,"visible":false}}
{"op":"depth","layer":"clip"}
{"op":"add_animation","layer":"clip","effect":"program","name":"stand","start":0,"duration":3,"inputs":{"words":"sign"},"code":"<WGSL below>"}
```

```wgsl
//! input words
fn paint(uv: vec2f) -> vec4f {
  let c = layer(uv);
  let shown = words(uv).a * smoothstep(0.58, 0.62, depth(uv));
  return vec4f(mix(c.rgb, vec3f(0.95, 0.9, 0.8), shown), c.a);
}
```

Fog is the same idea: `mix(c.rgb, haze, smoothstep(0.2, 0.9, depth(uv)))`.

## A camera move through one picture

```json
{"op":"depth","layer":"photo"}
{"op":"add_animation","layer":"photo","effect":"program","name":"through","start":0,"duration":3,"hold":true,"code":"<WGSL below>"}
```

```wgsl
//! grid 300
//! copies 2
fn bend(uv: vec2f) -> vec3f {
  let t = ease_both(progress);
  let p = space_at(uv, 2.0) + vec3f(0.0, 0.0, 300.0 + 300.0 * t);
  return turn(p, vec3f(0.0, mix(-0.06, 0.06, t), 0.0));
}
fn paint(uv: vec2f) -> vec4f { return space_color(uv); }
```

- A big turn still shows where the picture ends: start pushed in (the 300 above).
- What was hidden is filled from its surroundings. A push and up to about 0.1 radians hold up; a big
  turn around a close face shows the filling.
- `space_color` can be lit too: multiply it by `lamp(space_uv(uv), at, reach)`.

## Read it before you trust it

`look {mode:"frames"}` on a program that returns `vec4f(vec3f(depth(uv)), 1.0)` shows the map. Glass,
mirrors, smoke and thin wires often read wrong. Every shot is scaled on its own, so 0.5 in one shot
is not as far as 0.5 in the next.
