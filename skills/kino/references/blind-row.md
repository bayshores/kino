# The blind row: does my picture look like the real ones?

Whoever made a picture can't see it with fresh eyes anymore. So put your picture in a row with four real ones
and ask six strangers which one doesn't fit. For a picture that has to look like its references: a drawn
figure, a style frame, a place. For story and faults use the [viewer](viewer.md) and the [critic](critique.md).

## Build the row

- Take 4 frames of the references, from four films if you have them. Same kind of shot, same light, the subject
  about as large, equally sharp, no name or logo on them. Even light beside your night picture judges the light.
- Yours comes the same way they came. Out of a film file they are soft and compressed, and a clean picture gives
  itself away: `render {action:"start", quality:"draft", out:"<folder>/mine.mp4"}`, then import that file.
- Build it in a project of its own, all at one size, yours at a place a die picks (here the third):

```json
{"tool":"edit","ops":[{"op":"add_layer","layerType":"video","name":"a","properties":{"src":"<reference 1>","mediaOffset":12,"x":0,"y":0,"width":628,"height":353}},{"op":"add_layer","layerType":"video","name":"b","properties":{"src":"<reference 2>","mediaOffset":40,"x":646,"y":0,"width":628,"height":353}},{"op":"add_layer","layerType":"video","name":"c","properties":{"src":"<your draft>","mediaOffset":2,"x":1292,"y":0,"width":628,"height":353}},{"op":"add_layer","layerType":"video","name":"d","properties":{"src":"<reference 3>","mediaOffset":7,"x":0,"y":371,"width":628,"height":353}},{"op":"add_layer","layerType":"video","name":"e","properties":{"src":"<reference 4>","mediaOffset":21,"x":646,"y":371,"width":628,"height":353}}]}
{"tool":"look","mode":"frame","t":0,"width":1920}
```

## Ask

Three new judges, each alone, get only the picture `look` wrote and these words. Not that one is yours:

```
Five frames, numbered from left to right, top row first. Which one fits least with the others, and what do
you see first that says so? Then give each frame 1 to 10 for "<a frame of this kind of film>".
Answer: ODD <number> · <what you see>, then SCORES <five numbers>. Open nothing else.
```

The judges must not know which picture is yours. But an AI helper often reads your project's notes before it
starts, and they may say what your picture looks like. That happened to us: all 6 judges picked ours. Then 6
judges who had not read the notes saw the same pictures, and none of them picked ours.

- Start each AI judge fresh, so it sees only the picture and none of your notes or earlier chats. The easiest
  way is to run it in an empty folder with its memory off.
- Before the AI judges see the picture, ask one of them what it already knows about your project. The answer
  has to be: nothing. If it knows something, don't use these judges.

## Test the row before it judges yours

They have to name one, so they name a real frame too when there is no better. Put two other pictures in the
place of yours, three new judges for each:

1. A fifth real frame, chosen like the four. At most 1 of 3 may pick it.
2. An old picture of yours that is known to be bad. At least 2 of 3 have to pick it.

A row that fails one of them gets other neighbors, never other limits. In one of ours all four frames had even
light, and a real face lit from the side was picked by 3 of 3. A row that passed can be used again.

One bad frame in the row can hide what is wrong with yours. We hid our drawing among four real film frames and
asked six judges which one doesn't belong. They all pointed at a real frame, because it was the weakest. So we
swapped it for a better one, and then all six pointed at ours.

## Read the answers

- All three pick yours: stop here. Change what two or more of them named, one group of things at a time. What
  only one names, or what two contradict each other about, is noise.
- Else a second round: a second row that passed its tests, another place, three new judges. Yours passes when
  at most 2 of all 6 picked it and its score is at most half a point under the weakest real frame.
- Exactly 3 of 6: ask six new judges once more. It passes with at most 5 of all 12.
- After one round say "1 of 3, second round open", never "it passed". A picture that two of three people would
  find gets through one round in 1 of 4 tries, and through the whole test in 1 of 8.
- When a real frame is picked, read why. One of ours stood out only for its thick, even, nearly black lines:
  a fault that yours may have as well.
- A changed picture starts again at the first round. Tell the person the counts.

Look at it yourself first, at 4 times the size: the judges do not see small faults. Used on drawn faces, hands
and figures so far, not on films or type. The test is strict: nothing we drew has passed it yet.
