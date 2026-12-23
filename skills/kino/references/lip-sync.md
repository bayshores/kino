# Lip sync

`lip_sync` lines up the mouth in a clip with a spoken or sung line that is another layer. It only
chooses and retimes frames the clip already has. It never draws, generates or bends a mouth.

## Drawn characters and real people

- **Drawn, animated or puppet characters**: say `character:true`. Frames are retimed inside one
  shot: forward where they can, with holds and steps back of at most 6 frames where the mouth
  needs them.
- **Real people**: leave `character` out. kino picks which stretch of the clip fits and plays it
  at one steady speed (0.85x to 1.15x). It does not reorder or loop their frames to make them
  appear to say words. Never say `character:true` for a real face, a photo or a face made to look
  like a real person.

kino cannot tell the two apart; you look at the clip and say it.

## The call

```json
{"op":"lip_sync","layer":"clip","voice":"reading","character":true}
{"op":"lip_sync","layer":"clip","voice":"reading","character":true,"mouth":{"box":[51,20,15,20],"at":3.5}}
{"op":"lip_sync","layer":"interview","voice":"reading"}
```

- `voice`: the layer that is heard (audio, or a video with sound). For a song kino
  uses the song's vocals alone, and the receipt says so.
- `words`: the line as spoken, when the transcript is wrong or there is none. Without word times
  they are spread over the line by loudness, which is less exact.
- `from`, `to`: scene seconds, for one line of a longer voice. A call takes up to 40 s.
- `mouth`: for drawn faces Apple Vision does not find. `box` is `[x, y, width, height]` in percent
  of the source frame, from under the nose to the chin and a little wider than the open mouth;
  `at` is the file second you read it at. `point` works too. kino follows the box and measures
  the dark or red patch in it, so pick a second where the mouth is plain to see, inside the shot
  the clip plays most (only that shot is read).

## What it writes

Keys named "Lip sync" on the layer that animate `clipTime`, the second of the file on screen. They
are ordinary keys: change, delete or copy them like any other. Running the op again replaces them.
The clip's own sound is turned off, because it no longer fits the picture. You can write
`clipTime` yourself with `add_animation {layer, from:{clipTime:12.4}, to:{clipTime:13}, start:1, duration:2,
easing:"linear"}` (3 or more points go in `keys`, see [behaviors](behaviors.md)); it moves the
picture only, never the sound.

## Reading the receipt

`before` is the clip simply playing, `after` is the result: how much of the voice's open time finds
an open mouth, how much of its closed time (pauses, p, b, m) finds a closed one, and how many p, b
and m sounds met closed lips. These compare mouth opening with the voice. They do not read
mouth shapes: an "oo" and an "ah" both count as open. It also counts the frames that step back,
hold and skip, and the largest jump outside the mouth against plain playing.

Nothing is changed when the mouth cannot be read, hardly moves, or no choice of frames gains 3
points or more; the answer says which.

## Seeing it

`look {mode:"motion", ref:"lips", layer:"clip"}` draws the mouth every few frames under the words
and the voice curve, the result above plain playing. Blue is the mouth now, gray is before, red is
where the lips should meet. Check that SHUT frames are shut, and that the head does not twitch.

- Twitching: give it more of the same shot to choose from (a longer clip, or a calmer shot).
- Closed frames look open: give `mouth` a tighter box.
- The receipt says `UNSURE`, or a frame marked SHUT is open (a beard, dark shading, light passing
  over a still face): name two file seconds you saw, `"mouth":{"box":[..],"at":3.5,"shut":4.1,"open":3.6}`.
  Every frame is then read by how near it is to each. Two seconds that look the same are refused:
  that shot has no talking to use.
- Two shots in the clip: only the one it plays most is used; `split_layer` at the cut first.
