# Matching cuts

A cut where the eye does not have to start over: the outgoing and the incoming frame share an
outline in the same place (a wheel becomes a moon), a subject's place and size, or a direction and
speed of movement.

## Find them

`look {mode:"source", pairs:true}` compares the project's videos and answers with a picture: one
row for each of up to 6 pairs (the last frame out, the first frame in as corrected, the two over
each other), marked C1 to C6 with the reason. Look at the third picture of a row: the closer the
two subjects lie, the less the eye jumps. The text gives file times, the correction and the
numbers, each 0 to 1:

- `outline`: how much the two subjects' shapes cover each other.
- `place`: the subjects' middle and size.
- `movement`: the same direction and speed, of the subject or the camera.
- `lines`: the edge layout of the two frames.

A pair made only of movement looks less alike in the still picture: judge it in motion.

## Make one

- `match_cut {pair:"C1", at:2}`: `at` is the scene second or cue the cut lands on. New layers
  `c1-out` and `c1-in` go above the last picture and under the text.
- `match_cut {from:{clip:"wheel.mp4", t:6.75}, to:{clip:"moon.mp4"}, at:2}`: your own moments, in
  seconds of the file. Without `t` kino picks the best one.
- `match_cut {from:{layer:"wheel"}, to:{layer:"moon"}}`: two video layers of one scene. Their trims
  move so the matching moments meet; without `at` the cut is where the outgoing layer ends.
- One after another: `from:{layer:"c1-in"}` leaves on the frame that shot has reached, so the cut
  before it stays as it was.

The incoming shot starts zoomed (at most 1.35x) and shifted to line up, and eases back to its own
framing in up to 1.2 s; no edge of the clip shows. A layer that is turned, slanted, grouped,
moving, smaller than the frame or zoomed around another point than its middle is cut but not lined
up, and the receipt says so.

Then `look {mode:"frames", from, to}` over the cut.

## Limits

- The first 120 s of each video are read, 4 frames a second; a shot needs 0.5 s before the cut and
  0.8 s after it. Files over 1080p are left out.
- Outlines and movement need kino's `kino-measure` helper (macOS 14 for outlines). Without it only
  the lines are compared, and the answer says so.
