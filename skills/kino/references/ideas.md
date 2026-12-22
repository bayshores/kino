# Ideas: one per video

A template video is a stack of safe defaults: a tagline, feature cards, the same change
between each, a glowing logo. People see it as AI-made in a second. Good edits have **one idea**
that comes from the material itself, and everything else serves it. How it moves (cuts or
dissolves, whole lines or word captions) comes from the references the person chose: write it
as the style spec (the techniques reference), not from habit.

Contents: Sketch several · Before you build · The story · What to look for · Copy · What check flags

## Sketch several, on real frames

1. **List 12 in words**: `look {mode:"variants", obvious, ideas:[{name, on}, ...]}`, a line each.
   - `obvious` is the film ten other agents would make from this brief: its surface, its first
     second, how the words arrive ("a lit phone on a desk; a note types itself; the letters
     scatter"). Leave all three behind, not only the ending.
   - `name` is something that **happens** to this subject, not a style: "the bell's first note
     shakes the rust off the word", not "gritty kinetic type". If it fits another video, drop it.
   - `on` is what it is made of and where. Four things done to one sheet of paper is one idea.
2. **kino draws 4 by chance**; `next:` holds them. Sketch those. Your favorite on the list is
   everyone's favorite: four agents once listed four different dozens and all built the same row.
3. **Sketch them**: the same call with `ops` in each (1 to 8 ideas) draws five moments of each on its
   own copy of the project (an empty one is fine) and saves nothing.
   - The moment itself, 2 to 4 s, with the real words and any real footage: words or clip first,
     then `add_animation {effect:"program", code}`. Leave out logos, captions and the rest.
   - A second word for the program to read is a text layer with `visible:false`.
   - Each row is spread over its own sketch: over `seconds` when the idea (or the call, for all) gives it, else its programs' `duration`,
     else their first 4 s.
4. **Read the sheet**: say what each row shows with its name covered. The sheet says which rows
   hardly move, name the same things, or repeat a recent video, and puts each one chance did not
   pick from your list beside your `obvious`: read the two together and say what really differs. None worth telling a friend about:
   draw again. Take the winner further alone (one idea, or `look {mode:"variants", layer, programs}`
   on it), then plan the video around it.

## Before you build

1. Save the person's material as sources: their message, the README, the script, a
   transcript. `edit {ops:[{op:"source", name:"readme", text:"…"}]}` (12 sources of up to 8,000
   characters; `text:null` removes one). check's `own_words` then names on-screen text whose
   words are in none of them.
2. Read the material for the one thing only this product has: its own screen, its own log, a
   real number, a real moment, a quirk in its name.
3. Pick **one** idea from your sheet and save it on the brief:
   `notes {action:"brief", fields:{idea:{text:"the lock screen tells it", by:"guessed"}}}`.
   Saving only the idea keeps a confirmed brief confirmed; every stop shows it as `Idea:`, so
   the person can say no to it early.
4. Build the rough around that idea. A second idea is a second video.

## The story

Write it before you build, a line a beat, in the plan or each board shot's `why`. Any genre,
any length, has the same small arc:

- **Hook**: the first second gives a reason to keep watching (a face, a question, a sound).
- **Want or stakes**: what someone needs, or what goes wrong without it.
- **Obstacle or change**: the problem met, the turn, the before and after.
- **Payoff**: the want met, said once and clearly; the end card only names it.

A 6 s logo sting is a hook and a payoff. A 30 s promo gives each beat a shot or two. A 60 s
trailer has acts, each a small arc. Map the beats to the sound: the hook on the first downbeat
or word, the turn where the music changes (a drop, a pause, a new section), the payoff on its
biggest moment. With a voice, its sentences are the beats.

- One idea per beat. A shot that needs two lines to explain is two beats, or one too many.
- Text only for what the picture and the sound do not already say. Ask of each line what the
  viewer would miss without it. Few texts at once (`text_load` warns when they compete).
- A caption of someone speaking goes in quotes (or its own font, style or color), so it never
  reads as narration (`speech_quotes`).
- Check it on the sheet: say the story back a sentence a beat. A beat you cannot say is
  missing; one that takes two sentences is overloaded.

## What to look for in the material

These are places an idea may hide, not films to copy: used as they stand they are the next
template. Find the thing, then ask what could happen to it that nobody has seen.

- **Its own screen**: a lock screen, a chat, a terminal people know, with the repo's real words.
- **Its own record**: a log, commits, a receipt, a timeline that can tell the story by itself.
- **A real clock**: the gaps between real times say how fast things went.
- **One real number**, inside the thing that produced it. Never rounded, never invented.
- **A real artifact**: a thread, an email, a ticket, a note, with its sender, time and typos.
- **One frame, before and after**: the framing held, the change made in place.
- **The name's own quirk**: a crossed-out word, a lowercase style, a pun, a letter's shape.
- **What a shot already does**: a door, a wheel, a hand that can start the next thing.
- **What stands behind what** in a clip or one photo ([inside-a-shot](inside-a-shot.md)): what could
  come from behind it, burn inside it, or be passed on the way in.
- **A place the subject would build** ([drawn-places](drawn-places.md)): its own shape as a landscape, its
  word as houses, with a camera that goes through it.
- **Their own words**: one good sentence from the person or a user, attributed as given.

## Copy

- Every on-screen word comes from the material: the README's own phrasing, the script, the
  product's real UI text. Save it as a source so `own_words` can tell you when you drift.
- Your own line is fine when you mean it: waive `own_words` on that layer and say why in the
  board's calls.
- Never: "Introducing", "Meet", "Seamless", "Effortless", "Unlock", "Supercharge",
  "Revolutionize", "The future of", "All-in-one", three-word slogans ("Fast. Simple.
  Secure."), emoji. `stock_copy` names these.
- Name what is simulated ("alert simulated") on the end card when the video recreates
  something.

## What check flags

All warnings (they never block a render); each finding says what to do instead. The last four
of the table are kino's default style, not rules for every video: a style spec that wants the
technique, backed by a reference time or the person's words, turns them off (the techniques
reference has the spec and the technique rules: `text_slides`, `few_techniques`,
`technique_repeat`, `metronome`, `beat_kick`, `flat_sections`).

| Rule | Flags | Instead |
|---|---|---|
| `own_words` | on-screen text whose words are mostly in no source | the material's words, or waive |
| `text_load` | texts asking for 24+ characters a second together, or 3+ separate texts over footage | drop, merge or move a line; let the voice or picture say it |
| `speech_quotes` | spoken captions that look like a line nobody says | quotes, or another font, style or color |
| `stock_copy` | stock promo phrases, three-beat slogans, emoji | one concrete line |
| `text_glow` | a glow (wide shadow, no offset) on text | no glow (the fix removes it) |
| `same_entrance` | 4+ texts all entering with one preset | an entrance that fits each moment; quiet when the spec wants that entrance |
| `word_by_word` | 3+ texts revealed word or letter by letter | whole lines, or word captions if the spec wants type-words |
| `soft_cuts` | a fade or blur at every section change (3+) | varied changes; off when the spec wants dissolve, fade-black or blur-through |
| `blurred_backdrop` | centered text over blurred full-frame footage (not a fill behind sharp footage) | sharp footage, or a depth-blur in the spec |

The older look rules still apply: `centered_run`, `card_grid`, `accent_stripe`,
`glow_blob_pill`, `gradient_text`, `neon_on_dark`, `default_font`.
