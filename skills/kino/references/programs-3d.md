# GPU programs: letters and dots in 3D, throwing, piling up, light

Read [programs](programs.md) first. More: [programs-more](programs-more.md), [programs-examples](programs-examples.md).

## Letters in 3D

- Each letter carries only its own ink, at the place, stroke, shadow and animation the text has. It
  is drawn again with more pixels when it comes close, so it stays sharp. `d.size` is its ink width:
  scale it with `d.size *= 0.5`. `d.image = 0.0` paints its shape in `d.color`. Spaces are no dots.
- For thick letters, move each copy along the turned letter (the fragment below), 1 to 3 units apart:
  wider gaps show as slices from the side. Only copy 0 has the layer's shadow.
- At most 65,536 letters times copies. Not on a repeater. Put glow and blur effects after the program.

Thick letters that tumble in one after another (text layer):

```wgsl
//! dots letters
//! copies 40
//! param side color = #e0432a
fn scatter(d0: Dot) -> Dot {
  var d = d0;
  let away = 1.0 - ease_both(time * 0.8 - d.index * 0.18);
  d.turn = vec3f(0.35, -0.55, 0.0) + away * (d.pick - 0.5) * 9.0;
  d.pos += vec3f((d.pick.x - 0.5) * 900.0, -500.0, -900.0) * away;
  d.pos += turn(vec3f(0.0, 0.0, (copies * 0.5 - copy) * 2.0), d.turn);
  if (copy > 0.0) {
    d.image = 0.0;
    d.color = vec4f(side.rgb * mix(1.0, 0.25, copy / copies), 1.0);
  }
  return d;
}
```

## Dots that remember: `fly`

`fn fly(d: Dot) -> Dot` runs for every dot on every tick (`rate`, `steps`), and what it returns is
kept. Then kino moves the dot: `pos += vel * dt`, `turn += spin * dt`. `scatter` is optional and
only decides how the kept dot is drawn. Works with tiles, `ink`, letters, words and lines.

- More on a Dot: `vel` (scene units a second, y down), `spin` (radians a second), `age` (seconds; 0
  on its first tick: set its start there; return 0 to start it again), `mem` (your own vec4f).
- It reads what `step` reads, and `uv_of(d.pos)`. With `force`: `d.vel = vec3f(stream(uv_of(d.pos)), 0.0)`.
- `crowd(d, radius)` gives `count`, `pos` and `vel` (means of the others) and `push` (away from close
  ones). The radius stops at 0.15 of the scene's long side.
- `//! solid 1` (0..1 of their size): dots do not pass through each other. `d.solid = 0.0` lets one
  through. The floor and side walls are the scene's edges, or `//! floor 200` and `//! walls -300 300`
  from the layer's middle, or `open`. `//! bounce 0.2`, `//! friction 0.5`.
- The body is as large as the `d.size * d.stretch` that `fly` returns, and grows and shrinks with it:
  `d.size = d.wide.x * 1.4` (it is kept, so `*=` adds up on every tick). `scatter` changes only the
  picture: a letter made larger there overlaps the others and sinks into the floor.
- Solid is flat (x, y, `turn.z`). Fast or small dots need `//! steps 4`.
  Letters that start inside each other part within 0.1 s: start them apart if that push must not show.
- At most 200,000 dots with memory, 60,000 with `crowd` or `solid` (2,000 solid letters, words or
  lines). `copies` share one memory.

A word thrown up, falling in a pile:

```wgsl
//! dots letters
//! solid 0.95
//! walls -300 300
//! bounce 0.3
//! steps 4
fn fly(d0: Dot) -> Dot {
  var d = d0;
  if (d.age == 0.0) {
    d.vel = vec3f(-d.pos.x * 0.95, -1100.0 - 500.0 * d.pick.y, 0.0);
    d.spin.z = (d.pick.z - 0.5) * 12.0;
  }
  d.vel.y += 2600.0 * dt;
  return d;
}
```

### Letters as solid bodies

`//! dots lines` keeps a phrase on one line together as one body, `//! dots text` one of several lines.
Solid letters, words and lines meet by their ink, not their box: they tip over, lean and lie in each
other's gaps. `//! solid on rock` also lands them on the solid part of an input (a logo, a cut-out
person), which pushes them when its layer moves. Motion inside a clip pushes but does not drag them.
With `d.solid = 0.0` a letter passes other letters and still lands on the input.

```wgsl
//! dots letters
//! input rock
//! solid on rock
//! bounce 0.2
//! steps 4
fn fly(d0: Dot) -> Dot {
  var d = d0;
  if (d.age == 0.0) {
    d.pos = vec3f(d.home.x, -650.0 - d.pick.x * 1100.0, 0.0);
    d.spin.z = (d.pick.y - 0.5) * 5.0;
  }
  d.vel.y += 1500.0 * dt;
  return d;
}
```

## Sun, shadow, focus, shutter: `scatter`, `fly` and `bend`

Header lines, each off when left out:
- `//! sun <x> <y> <z>`: where the light is, as a direction from the layer (x right, y down, z toward
  the viewer, at least a little). Turned dots and surfaces get lighter and darker with it.
- `//! shadow <0..1> [softness 0..1]`: they shadow each other and the layer's flat plane (z = 0), so
  what stands off it (`d.pos.z`) shows a shadow on the picture under it. Letters cast their ink.
  Shadows soften with height. Glows (`d.round = 2`) cast none.
- `//! ball [roughness 0..1]`: dots with `d.round = 1` are balls that meet as balls: beads, sand.
  Not for text dots. In a `bend`'s `paint`, `shade(color, normal, rough)` is the same light.
- `//! focus <z> <strength 0..1>`: sharp at that z, soft nearer and farther. Add
  `//! param focus -1500..600 = 0` and animate it to rack focus.
- `//! shutter <0..360>` (or a share up to 1): motion blur along each dot's own way; 180 is film. It
  never doubles the scene's own motion blur. Up to 24 draws a frame, so put it on last with many dots.

Only this program's dots blur and shadow each other: `focus` leaves the picture under them sharp.
Letters that land on a picture, with their shadows:

```wgsl
//! dots letters
//! sun -0.6 -0.8 1
//! shadow 0.6 0.4
//! focus 0 0.7
//! param focus -1500..600 = 0
//! shutter 180
fn scatter(d0: Dot) -> Dot {
  var d = d0;
  let t = clamp(time * 1.6 - d.index * 0.12, 0.0, 1.0);
  let up = pow(1.0 - t, 3.0);
  d.pos += vec3f(-260.0, 120.0, 900.0) * up;
  d.pos.z += 70.0;
  d.turn = vec3f(1.1, -0.6, 0.5) * up;
  return d;
}
```
