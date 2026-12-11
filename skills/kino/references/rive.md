# Rive files in script layers

Contents: Import and play, Choose what plays, What does not work.

A Rive file (`.riv`, exported from the Rive editor) holds vector artboards with timeline
animations and state machines: rigged characters, icons, logo moves. kino plays one in a
script layer with its own player module, offline (the Rive player ships with kino, MIT license).
You write no Rive code.

## Import and play

1. `project import /absolute/path/file.riv` gives a `src` such as `/api/media/<id>.riv`. A file
   is at most 64 MB.
2. The import's `next:` is a ready `add_layer` op: a script layer as big as the video, playing
   the file's default artboard and its first animation. Send it as it is.
3. Move and size it like any layer (`update_layer {layer, properties:{x, y, width, height}}`).

The layer's time starts when it shows: `time` 0 is the first frame of the animation. A
timeline animation loops, plays once or ping-pongs as it was made in Rive.

## Choose what plays

The layer's inputs, changed with `update_layer {layer, properties:{values:{...}}}`:

| key | value |
| --- | --- |
| `file` | the `.riv` src |
| `artboard` | an artboard's name; `""` for the file's default |
| `animation` | a timeline animation's or a state machine's name; `""` for the first animation (or the first state machine when there is no animation) |
| `speed` | 0 to 4; 1 plays at the speed it was made, 0 holds the first frame |
| `fit` | `contain` (all of it shows), `cover` (fills the layer, edges cut) or `fill` (stretched) |

A name the file does not have fails with the names it has, for example
`artboard "Truck" has no animation or state machine "run"; its animations: "bounce", "idle",
"curves"; its state machines: "drive"`. `look {mode:"frame", t}` shows that error; use one of
the listed names.

```text
update_layer {layer:"rive", properties:{values:{animation:"curves", speed:1.5, fit:"cover"}}}
```

A state machine plays from its entry state with no clicks or inputs set: what it does on its
own. To show a particular reaction, pick the timeline animation that holds it.

`check` draws the layer to see whether it moves. An animation that plays once and stops leaves
the layer still after it, and `held_static` says so: pick a looping animation, or give the
layer's time to something else.

## What does not work

- A picture or font that the file downloads (a referenced or hosted asset in Rive): the layer
  fails with the asset's name. In Rive, set those assets to be embedded and export again.
- A file in a Rive format other than 7 (an old editor's): the import refuses it; export it again.
- Clicks, hovers and other interaction: a video has none.
- Lottie export: refused, as for every script layer. Render MP4, WebM, MOV, GIF or PNG.
