# Check and look

`check` measures; `look` shows. Polish a viewer calls sloppy though gates pass: taste reference.

Contents: Check · Looking · Review before final · Building in order

## Check

- Each finding says what it measured, what is required and a fix op. What a rule
  measures: `library {topic:"rules", name:"<code>"}`. The same call with a page's name (`light`,
  `blur`, `cutout`, ...) reads that page; add `search:"<word>"` for only the lines that hold it.
- `check {fix:"auto"}` applies the `(auto)` fixes in one edit, re-checks (3 rounds, 40 s at most; fixes it had no time for are named, and the same call goes on with them): call it once. With `rules:[...]` only those rules' fixes apply. A warning's fix skips layers
  your last edit moved, a waiver names or a spine beat uses.
- First `check` ends with `Rules:`; a same-rev repeat is 1 line (`{rules:true}`: all).
- Footage: `speech_cut` (sound reference), `soft_upscale` (drawn over 1.3x its file; block step:
  color reference; a file on several layers lists them in `refs`; waive per layer), `crop_no_subject` (a crop tighter than filling the frame takes, or one that cuts off a marked subject), `head_cut_off` (Mac), `jump_cut` (waive either layer), `frozen_footage`
  (picture stops 0.3 s+: start earlier, mediaSpeed 0.85+, or cut away), `out_of_sync`.
- `covered_layer`: a solid shape, mp4 or jpg above hides a layer (png, webm, mov may be clear).
- Motion rules (camera, brightness, frozen pictures): motion reference.
- Contrast: under 0.2 s warns, longer is an error; the fix tries a scrim, a halo, a darker place, larger text, a plate.
  Under a program: judged where the program draws the letters, over the stretches they read best, so they may arrive, burn or take a hit; reported when those are too short to read.
- A layer a program changes or reads, or one a full picture hides, is looked at in the drawn frames before `overlap` or `contrast` names it; `fix:"auto"` never moves it.
- `flashing` lists every flashing span of the scene in one line (times, the layer that changes the brightness or the shots that cut, flashes a second), with the worst second and where. "in strong red" is about the color: it flashes at the same brightness too. A clip that flashes by itself counts, at the size and speed it has in the scene. "I didn't check for flashing" names what could not be read (a clip over 20 minutes, more busy pictures than one check draws): look at those seconds yourself. `luma_jump`: a program that switches half the picture or more in one frame is a cut; a last cut to a black that stays is none.
- `check` and the gate before a final render read the same frames at the same fps. A render at another fps says so: `check {"fps":60}` reads its frames. `check {pixels:false}` names the rules it did not look at.
- Numbers that count in one place (1, 2, 3 ...) are read by the last one: no `reading_time`, `hold` or `monotone_caption_layout` for the steps. A `reading_time` fix keeps words inside their layer and shot.
- Music or effects: `update_layer {layer, properties:{role:"music"}}` or `role:"sfx"` on a sound layer decides it for every rule, the ending and the ear reports. Without a role: its name (theme, score, foley, ambience); else a `make_sound` layer is an effect, and any other sound with a steady beat is music. Nobody is listened for in an `sfx` layer.
- Words whisper doubts (a cough, wind, a line said too fast for a mouth) are not speech: no `speech_cut`, no ducking.
- With sound in the scene, `check` adds a `mix:` line: each place the mix passes the master
  limiter at loudness `"off"` (time, dB over, layers, xN to clear it), then what the default
  `"auto"` gain does to the same peaks. `look {mode:"motion", ref:"sound"}` lists them (worst 6). `look {mode:"audio"}` draws the sound under its frames.
- `check` and `look` review print `bare background @T s` (time, frames, color, brightness, closing call) where background shows between shots or at scene ends (fades or text cards excluded).
- `bare strip`: full-frame picture leaves an edge uncovered for its shot (gives edge, px, scale or x/y fix). Facts never block.
- Counts line (`status`, receipts, `check`): `err, warn`, open finding names, `N waived` + waived names, plus `· N warn stop(s) a final render (rule xN)`.
- Full-frame footage added over a text shown at the same time goes under it; the receipt names the `move_layers` call that puts it back.
- `default_font` fix: `library {topic:"fonts", search:"<type label words>"}`.
- `check {rules:["missing_glyphs"], fix:"auto"}` applies the glyph-range fix; with no font that has the characters, the receipt names one to import.
- `opacity` 0 under a fade-in warns: `update_layer visible:false`.
- Errors, and in a real edit warnings except taste ones (they ride on the final's receipt), block final. On purpose:
  `{"op":"waive_check","code":"overlap","target":"*","reason":"meant"}`; `target` is
  what check printed after the rule: a layer's name or code, or the scene (`s1`); `targets:["L3","room-*"]` waives each layer or scene it matches with one reason. `quote` (the person's words) and named layers, never `*`:
  what viewers see, `crop_no_subject`; whole-scene `held_static`, `text_slides`, `ending_seen`,
  `music_stall` the scene. `head_cut_off`, `narrow_window`, `soft_upscale`: named layers.
  Reason names: `ask_unmet` the origin word; `default_font`, `type_seen` a moment you
  labeled type (`yt:<id> @4.4`); `reference_range` its rows (dark footage: its fix is `lift_dark
  {layer}`). `shape_guess`: never. A second `reference_range` waiver for other rows keeps the first; any other code keeps two on one target when each passes `detail:"<word>"`.
- AI tells warn: `own_words` (no `source`), `stock_copy`,
  `same_entrance`, `word_by_word`, `soft_cuts`, `blurred_backdrop`, `text_glow`, `page_chrome`,
  `split_card_layout`, `seen_before`, `type_seen` (like a recent project's: set from references).
- Set `role` on layers (headline, cta, logo, hero, decor, `ui`: product text, contrast only)
  and `videoType`. Checker facts: `library {topic:"rules", name:"quality-settings"}`
  (roles, videoType, assertions, waivers, face and crop findings) `"quality-references"`
  (reference rules) and `"quality-final"` (board stop, final render).
- luma_jump, reading_time, hold, type_min, safe_zone turn to advice when 2+ saved, measured references go as far; past them, by how much.
- A slow linear move (under 4% of the frame diagonal a second) still running when its layer leaves passes linear_motion: no waiver.

## Looking

- CLI: pictures print as `image <path>`: Read all in one message. `next:` is on line 2 too.
- `sheet` (default): about 12 tiles a scene; with cuts, a tile or more a shot, labeled
  `2 · 1.42s` (24 shots at most; `from` shows the rest); several scenes: one frame each.
  `sheet {from, to}`: one stretch.
- look sheet, look review and check print `returns: <thing> at <times> (what changes)`: each made
  layer, word, image, move or shot shown at 2+ places, ending `first and last picture alike: 0.85 (1 = same)` with pixels on. A fact. A group, or layers named by number, is
  one device: `tread (4 layers) at 1 2 3 ×3`.
- `check` and `status` print `made: X% of the time, Y% of the frame area (N frames at 30 fps; footage and found clips never count; by time: type, graphic, cutout, particle, matte)` after `returns:`. Made: lettering that is not a caption, drawn shapes, layers a move placed, cut-outs on a new plate or with a look, particles, mattes, and what a program draws on a shape (`graphic`; `type` only while a text it reads shows in its picture) or prints over a clip. A caption and its pill print as `captions (not made): X% of the time, Y% of the area`; a cut-out over its own clip is not made. Then `deck: N of M cards unused (names)` and `your references' made labels by eye: a of b moments (p%)`. Area counts layer boxes (a cut-out's subject box), an upper bound; a look on a cut-out over its own clip counts as made time but a guessed quarter of its box in area.
- `check` (and an edit that moved a shot) prints `variety:`: shots per source (one found video is one source), `reshown:` source time shown again, `stacks:` move kinds per shot (not color grades), `cards:` text styles per role; style bible moves and moments are `declared motif`. When narrow it offers unused scanned shots, else `notes {action:"needs"}`. Advice: no waiver, no error.
- `frame {t, width?}` (up to 1920 px). `frame {t, crop:[x,y,w,h]}` shows that part of the scene at 100%, as the export has it: judge letter edges and fine lines there. `zoom {layer, t?}`, `strip {anim}`,
  `compare {rev}`, `variants`. `changed` after an edit of several spans shows a frame in each, labeled `<t>s in <from>-<to>s`; spans left out come back as a `look {mode:"frames", times:[...]}` call.
- `zoom {layer, grid:true}` adds a labeled grid over the layer's own box (picture only); the answer maps cells to its units (`cell C2 is x 160-240, y 80-160`) to fix path points.
- `motion {from?, to?}` (graph and trace, no render), `frames {from, to?}` (each 30 fps frame):
  motion reference.
- `source {layer, t?}`: a video layer's whole source frame (default: mid-screen-time), a 10%
  grid, the crop dashed, subject boxes (`agent`: from `mark_subject`; `vision`: Mac only), the
  result. Cropping: framing reference. `crop:[x, y, w, h]` (% of the clip) shows that part of the
  file large under the same grid: read there what `cut_out {points}` and `track {point}` take.
- `source {pairs:true}`: up to 6 matching cuts between the project's videos, as a picture with codes for `match_cut` ([match-cuts](match-cuts.md)).
- `board {page?}`: the storyboard, 4 shots a page (storyboard reference).
- `heroes`: candidate moments; pick 3 by eye with `pick:[n,n,n]`.
- `try {option?, round?, t?, from?, to?, times?, every?}`: frames of a `notes try` or sketch clip (no `option`: all ready options in rows; `option:"A"`: 12-frame sheet, single `t`, stretch, or `times`/`every`; CLI: `kino look try A`).
- look {mode:"frames", times:[0.5,1,1.2], layer:"title"}: up to 60 chosen times as labeled pages, cropped to a layer; few times get bigger tiles, `width` asks for a tile size. With from/to, `every:4` is each 4th frame; `every:1.5` or `"2s"` is seconds.
- look {mode:"frame", ref:"contrast@title@1.2"}: one finding of `check` (`<rule>@<layer>@<seconds>`)
  in plain words with its spot framed in red, and another way out when the first fix did not hold.
- look {mode:"frame", times:[1,1.45,1.9]}: 2 to 4 times side by side; an edit that adds a move ends its receipt with this call.

## Review before final

`check` misses what only eyes catch (a subject cut off). The QC loop:

1. `edit`, then read the receipt: `newFindings` (at most 5, codes and times) are what it
   brought in; fix them next.
2. `look {mode:"review"}` (a scene; `from`/`to` for a stretch) picks the moments that matter
   (cuts, effects, moves, text landing, quiet stretches), riskiest full size. Each tile: frame,
   time, what happens, findings in yellow. Cuts add seam rows (motion reference).
3. Study every frame for type, wrapping, overlaps, framing, empty space, artifacts; fix all in one `edit`.
4. `look {mode:"review"}` again shows only the moments whose picture changed.
5. Saved references: with no `look {mode:"versus"}` in 10 revs, final runs it: rows by place
   (opening, loudest change, ending), gaps in fill, contrast, drift, range, softness, accent. A
   lost judge round blocks; skip with `waive_check {code:"reference", target:"*", reason}`.

## Building in order

A rough whole scene first (often one `compose`), then at most 3 sections: 1 supporting parts, 2 motion and timing, 3
polish (color, type, sound). Each is one `edit`, then `look {mode:"sheet", from, to}` over its time; those looks are your pass. With the fixes in one more `edit` that is
at most 5 edits to build it; the storyboard, a redo the person asks for at a stop and a retry come on top.
