# Data lists and shared code: written once, read by many

## One table that the picture and the sound both read

Hits, bites, sparks, the path of a light: write the events once, as a named list of rows, and let any
[program](programs.md) and any [make_sound](sound-code.md) read it. Do not paste the numbers into the code.

```json
{"op":"set_data","name":"bites","rows":[[1.2,300,80],[1.9,420,95],[2.05,610,240]]}
{"op":"add_animation","layer":"plate","effect":"program","data":["bites"],"code":"<WGSL>"}
{"op":"make_sound","name":"crunch","at":0,"dur":8,"data":["bites"],"code":"<JavaScript>"}
```

- A row is 1 to 4 numbers and you decide what they mean. Put the time first, in seconds of the scene.
  Up to 4,096 rows a list and 16 lists a project; one program reads up to 4.
- `set_data` with the same name replaces the rows. Every program that reads them draws the new ones, and
  every sound made from them is made again in the same edit. `rows:null` removes the list.
- Rows can go straight in the op: `data:{bites:[[1.2,300,80]]}` saves them as the list `bites`, so
  another op can read them with `data:["bites"]`. `data:{bites:"storm"}` reads the list `storm` under
  the name `bites`: the same code with another table.
- `data` also works on `transition {name:"program"}`, a compose beat's `program` and `transition`, the
  `programs` of `look {mode:"variants"}`, and `update_animation {properties:{data}}`.

### In a program

`bites(i)` is row `i` as a vec4f (missing numbers are 0), `bites_len()` how many rows there are, and
`bites_at(t)` the row at time `t`, mixed between the two rows around it (before the first and after the
last it holds). `AT + time` is the second of the scene; `AT` is there in every program, with a list
or without. In code used without `data`, the header line `//! data bites` does the same.

```wgsl
//! data bites
fn paint(uv: vec2f) -> vec4f {
  var hole = 0.0;
  for (var i = 0; i < bites_len(); i++) {
    let bite = bites(i);
    let grown = smoothstep(0.0, 0.15, AT + time - bite.x);
    hole = max(hole, step(distance(uv * size, bite.yz), 40.0 * grown));
  }
  let c = layer(uv);
  return vec4f(c.rgb, c.a * (1.0 - hole));
}
```

Every pixel walks the whole list. With thousands of rows, start at the ones that matter now, or draw
them once into a `step` picture.

### In a sound

`bites` is an array of rows and `bites_at(t)` the mixed row. `AT + t` is the second of the scene:

```js
const crunch = noise(5), soft = lowpass(), next = bites.slice().sort((a, b) => a[0] - b[0]);
let i = -1;
function sample(t) {
  while (i + 1 < next.length && next[i + 1][0] <= AT + t) i += 1;
  const since = i < 0 ? 9 : AT + t - next[i][0];
  return soft(crunch(), 900 + 2000 * hit(since, 0, 0.001, 0.03)) * hit(since, 0, 0.001, 0.09) * 0.8;
}
```

### A path: a moving light, or something followed in a clip

A table of `[time, x, y]` and one call is a path. `track` ([cutout](cutout.md)) makes one from footage: its
name reads like a list, with rows `[scene second, center x, center y, width]` in scene pixels.

```json
{"op":"track","layer":"drive","at":1,"point":[50,40],"name":"lamp"}
{"op":"add_animation","layer":"drive","effect":"program","data":["lamp"],"code":"<WGSL>"}
```

On a layer that fills the frame, a glow that stays on it:

```wgsl
//! data lamp
fn paint(uv: vec2f) -> vec4f {
  let at = lamp_at(AT + time);
  let near = distance(uv * size, at.yz) / max(at.w * 3.0, 1.0);
  return layer(uv) + vec4f(1.0, 0.8, 0.5, 0.0) * exp(-near * near) * 0.6;
}
```

### A body along a path: a creature, a road, words that bend

`lamp_body(p, start, end)` lays the stretch of the path between two times out straight, as one smooth curve
through the rows. `p` is a place in the layer's units (`uv * size`), and it answers for the nearest place on it:
`side` (distance from the middle, plus on the right of its way), `along` and `long` (length from the tail,
and the whole), `part` (0 tail to 1 head), `width` (the row's fourth number), `t`, `at`, `way`. Move both
times and it swims; hold `start` and it grows. `lamp_curve(t)` is one smooth place on it.

```wgsl
//! data road
//! input words x2
fn paint(uv: vec2f) -> vec4f {
  let b = road_body(uv * size, AT + time - 2.0, AT + time);
  let tall = 70.0 * smoothstep(-0.05, 0.4, b.part); // thin tail; a steep end makes lumps
  let skin = words_fit(vec2f(fract((b.along - b.long) / 900.0), 0.5 + b.side / (2.0 * tall + 1.0)));
  return over(skin, vec4f(0.05, 0.2, 0.25, 1.0)) * smoothstep(1.0, -1.0, abs(b.side) - tall);
}
```

## Code that several programs share

Helpers of yours (a brush, a paper, the ink colors) are saved once as a piece and pulled in by one line:

```json
{"op":"set_code","name":"ink","code":"fn ink(uv: vec2f) -> vec3f { return mix(vec3f(0.07), vec3f(0.2), fbm(uv * 60.0)); }"}
{"op":"add_animation","layer":"plate","effect":"program","code":"//! use ink\nfn paint(uv: vec2f) -> vec4f { return vec4f(ink(uv), layer(uv).a); }"}
```

- `set_code` with the same name changes every program that uses it, and the receipt names their layers.
  `code:null` removes a piece nothing uses. Programs are checked as the whole edit leaves them, so
  the same edit may replace or delete one that the new text breaks. Up to 24 pieces a project.
- A piece may hold functions, constants, `//! param` lines and `//! use <other piece>`. A setting the
  program declares too keeps the program's line. Each program has its own copy: names never clash
  between two layers. A piece may hold a whole `solid` or `paint`. For a program that has its own,
  name the piece's `ball_solid` and call that from the program's `solid`.
- A mistake names its place: `piece ink, line 2: ...`. `inspect {targets:["code"]}` lists the pieces,
  `["code:ink"]` prints one. Copied layers, saved pieces and exports bring their code along.
