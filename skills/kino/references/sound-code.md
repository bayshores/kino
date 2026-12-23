# Sounds you write as code: `make_sound`

For a sound no library has, or one that must do exactly what the picture does: grains that rattle
while they move, metal that groans as it bends, a room that opens on a cut. For a plain door, step
or crowd, a real recording is better: `library {topic:"inspire", kind:"sounds"}`.

```json
{"op":"make_sound","name":"sand","at":16,"dur":5,"watch":"plate","params":{"push":2},"code":"<JavaScript>"}
{"op":"make_sound","name":"pull","at":"cue:cut","dur":1.2,"inputs":{"bell":{"layer":"score","from":13.1,"to":16}},"code":"<JavaScript>"}
```

- `sample(t)` is called 48,000 times a second in order and returns a number (-1 to 1) or
  `[left, right]`. Or `sound(L, R)` fills both channels itself.
- The same `name` again replaces the sound. Leave `code` out to keep it and change `params`, `at`,
  `dur` or `volume`. At most 60 s, and 30 s of work; it runs once, so a render never waits for it.
- It counts as an effect, so check asks no beat or music ending of it. Music you wrote yourself: name it so
  (`theme`, `score`) or `update_layer {layer, properties:{role:"music"}}`.
- Everything with a memory (`noise`, `osc`, filters, `modes`, `string`, `delay`, `room`) is made once
  outside `sample` and called for every sample.

## What it can read

- `data:["bites"]`: a table the picture reads too ([data-lists](data-lists.md)): `bites[i]`, `bites_at(AT + t)`.
  `AT` is where the sound starts in the scene, so `AT + t` is the second of the scene.
- `SR`, `DUR`, each param by its name; `beats`, `bars` and `cues.<name>` in the sound's own seconds.
- `inputs`: layers or media as recordings. `bell(t)` is its sound at `t` seconds, so speed, direction
  and jumps are only how you move `t`. Also `bell.left(t)`, `bell.right(t)`, `bell.L`, `bell.R`, `bell.dur`.
- `watch:true` (the whole picture) or a layer: `pic(t)` gives `light`, `motion`, `x`, `y`, `warm`, all
  0..1 (`warm` -1..1), at that moment. `x` and `y` are where it moves: use them to `pan`.

## The kit

- Shape: `hit(t, at, attack, fall)`, `step(a, b, x)`, `mix`, `clamp`, `gain(db)`, `note(midi)`, `pan(x, -1..1)`.
- Sources: `noise(seed)()`, `pink(seed)()`, `random(seed)()`, `osc("sine|saw|square|triangle")(hz)`.
- `dry_run:true` runs the code and says what it would sound like in numbers, or what is wrong.
- Bodies: `modes([[hz, seconds, amount], ...], level)(x)` rings like a solid thing when `x` hits it. Longer
  blows build up far over `x`: `level` (such as 0.5) is the peak it comes out at, so mix with that number;
  `string(lowest)(x, hz, seconds, bright)`; `convolve(a, b)` hears one recording through another.
- Tone and space: `lowpass()(x, hz, q)`, `highpass()`, `bandpass()`, `smooth(seconds)(x)`,
  `delay(longest)(x, seconds)`, `room(seconds, bright, size)(l, r)` gives the echoes only.
- All of JavaScript's `Math` by name (`sin`, `tanh`, `pow`) and `TAU`.

## Read the answer

You cannot hear it, so the receipt says what came out: the nearest sounds by ear model, each with
how near it is (1 is the same), and a sound over 10 s in up to three stretches. That is a hint, not a
verdict: a bell of six modes was told as a beep. The first sound fetches the model (72 MB, once): when
the receipt says so, send the same op again in a minute. Then sharp starts in scene seconds, level and
brightness along the time, and with `watch` the motion and light `pic` gave.
Starts should fall on what is seen. A level that stays flat while the picture changes, or silence where
it moves, means the numbers fed to it are too big or too small. Then see it with the rest:
`look {mode:"audio", from?, to?, layer?}` draws the frames, every pitch of the mix under them, and a row
for each layer. Even stripes for seconds are a drone; one block of color is noise that hides the rest;
a gap where the picture moves is a missing sound. Then `check` for the mix.

## What makes it sound real

- Start from the thing: what hits what, how big, made of what. Big is low and long, small is high and
  short; wood dies in 0.1 s, steel rings for seconds. High modes always die first.
- Pitches of a solid thing are not a neat 1, 2, 3 series (that is a string or a pipe).
- Excite bodies with short noise or a recording, never a bare sine. Two sides with other numbers are wide.
- Vary every repeat: `random` for strength, spot and time. The same click twice is a machine.
- Put it in the scene's room, and leave a gap for the song: a sound at 200 to 500 Hz fights the bass.

## Examples

Grains on a plate, as many as the picture moves (`watch`, `params:{"push":2}`):

```js
const pick = random(7), hiss = pink(3), low = bandpass(), top = highpass(), slow = smooth(0.06);
const left = modes([[1240, 0.05, 1], [2310, 0.04, 0.8], [3870, 0.03, 0.7], [5630, 0.02, 0.6]]);
const right = modes([[1410, 0.05, 1], [2620, 0.04, 0.8], [4150, 0.03, 0.7], [6020, 0.02, 0.6]]);
const grain = (go) => pick() < go * 0.035 ? (pick() * 2 - 1) * pow(pick(), 3) * 0.3 : 0;
function sample(t) {
  const go = slow(min(1, pic(t).motion * push));
  const wash = top(low(hiss(), 2600 + 3800 * go, 0.8), 900) * go * go * 0.12;
  return [left(grain(go)) + wash, right(grain(go)) + wash];
}
```

A steel door hit once in a hall:

```js
const body = modes([[58, 2.6, 1], [97, 1.9, 0.7], [163, 1.2, 0.6], [271, 0.7, 0.5], [449, 0.35, 0.4], [743, 0.15, 0.3]]);
const skin = noise(4), dull = lowpass(), hall = room(2.8, 0.3, 1.6);
function sample(t) {
  const blow = dull(skin(), 90 + 2400 * hit(t, 0, 0.001, 0.08)) * hit(t, 0, 0.001, 0.03);
  const dry = tanh(body(blow) * 3);
  const [l, r] = hall(dry);
  return [dry * 0.6 + l * 0.35, dry * 0.6 + r * 0.35];
}
```

A recording pulled into a cut: its own ring backward, faster, brighter and from left to right (`inputs:{"bell":...}`):

```js
const open = lowpass();
function sample(t) {
  const k = t / DUR;
  const x = bell(pow(1 - k, 1.6) * min(bell.dur, 3));
  return pan(open(x, 300 + 9000 * k * k * k) * k * k, mix(-0.8, 0.8, k));
}
```

Plucked strings on the song's beats, no two alike:

```js
const line = [45, 52, 57, 48, 55], r = random(3), n = noise(9);
const when = beats.length ? beats : [0];
const strings = line.map(() => string(60));
const force = when.map(() => 0.5 + 0.5 * r());
function sample(t) {
  let out = 0;
  for (let s = 0; s < line.length; s += 1) {
    let x = 0;
    for (let i = s; i < when.length; i += line.length) if (t >= when[i] && t < when[i] + 0.004) x = n() * force[i];
    out += strings[s](x, note(line[s]), 1.8, 0.4);
  }
  return out * 0.5;
}
```
