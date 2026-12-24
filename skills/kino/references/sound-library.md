# Sound library

kino ships CC0 sound effects and CC BY music (Kevin MacLeod) as its built-in library: a video never waits for files or a switch. Each pack or track downloads once, on first import, checked against the catalog (SHA-256).

## Sound effects

- `library {topic:"sounds"}` lists every effect, `search:"whoosh"` the ones that fit, as `sfx:<id> 0.4s: words`; the takes of one sound share a line (`sfx:swish-1 to swish-13 0.1-0.2s`), 40 lines a page (`page:2`). Search the on-screen action, never a mood ("epic whoosh"): whoosh, swish, click, pop, impact, boom, glitch, shutter, riser, door, camera, typing.
- `project {action:"import", file:"sfx:<id>"}` adds it with its credit (CC0 needs none in the video, but the sound stop names it).
- Openverse only with "Find music and clips online" on in Settings (the person's switch): `library {topic:"sounds", name:"openverse", search:"phone vibrate on a table"}` lists `openverse:<id>` sounds of 10 s or less with their license; import one the same way. 20 searches a minute. With a Freesound key in Settings, `freesound:<id>` sounds join the list.

- Real recordings (waves, foghorn, wind) from Wikimedia Commons: `library {topic:"sounds", name:"commons", search:"foghorn"}` lists `commons:<id>` files with length, size, license and author; best match of title and description first; import one the same way (its credit is recorded). One or two plain English words work best.

## Music

- Ask first: when `look_sound` says nothing about music (`library music` says so), ask for a mood or their own song before you pick; their file always wins.
- `library {topic:"music", search:"uplifting high 110-130"}` puts the best match first, by mood (uplifting, bright, playful, calm, warm, groovy, driving, tense, dark, mysterious, epic, sad, ambient), energy (low, medium, high) and a bpm or range. No search lists them all, 12 a page. Lines read `music:<id> 'Title' moods · energy · 128 BPM · 2:31 · genre · drop at 31.5s` (or `no drop`). A drop is measured: a jump of 9 LU in a second up to the track's loudest part; a soft swell is none.
- Take the first track that fits the story; never reuse the last video's track unless asked.
- `project {action:"import", file:"music:<id>"}` imports it and measures its beat. The tracks are Kevin MacLeod's (incompetech.com); the credit stays with the file.
- A track with a drop: put the video's key moment on it (`fit_music`). Without one, build energy with cuts and type.
- `look {mode:"board"}` page 1 prints the pace on each side of the song's turn beside your references', then the song's beat times; facts only. To put the cuts after the drop on those beats: edit {ops:[{op:"board", snap:"beats"}]} (cut times only; a move over 6 frames lapses an approval; a cut that would run a shot past its file's end is kept and named).
- `fit_music` alone after a board, under a late payoff, gives the same offer as `board {music}` (shot cues plus the payoff edit). Without `payoff` it falls back to 45% of the video: send the payoff again.

## Song cues and ending

Measured facts after `check`'s mix line and the limiter line of `look {mode:"motion", ref:"sound"}`. None is a finding.

- `cue: drop at 7.5 s ...` gives the mix in LUFS over the 1 s before and after each song cue (the drop first), the rise in LU, and the loudest kept line in the 2 s before it. It reads the mix as a default MP4 render plays it (`"auto"` gain, fitted limiter ceiling), so compare it there, not at loudness `"off"`.
- When the loudest 0.4 s in the 1 s before is over 1 LU above the before mean, the line adds `its loudest 0.4 s reading in the 1 s before: ... the 1 s after sits +X LU over it`: a small X means the rise comes from a dip, not a drop. `the 1 s before holds song's dip A-B s (...)` names where the song plays under half its level.
- `ending:` says whether the song stops hard (with or without an onset just before), fades (its length and the bar lines it crosses), plays to its own end, or is still up, and how long the picture runs after the sound. Bar lines come from the song's measured bars, else the line says they are a guess from the beat grid.
- The ending line lists the strong onsets within 2 s of the end and one edit that ends the song on the first: it stops there and an echo of that hit alone rings for 1.8 s (end moved, Ring volume out, a `... rings` layer, cue `song-ring-1`). The end-on-hit edit for a later end also lengthens the last shots: a video plays only up to its file's next saved shot change, then holds that frame; the line names each. After it the line reads `song rings from the hit at N s to the end`.
- A presence line gives the song's out time and its time under half volume, with the layers heard then.
- `retime {snap:"song", from, to, reach?}` moves each picture cut in the span onto the nearest strong song onset (else beat) within `reach` (default half the median shot); every layer keeps its file time. A cut that would cut a kept line or run a clip past its file stays; the receipt names why.
- When the song plays under half its own volume for over 40% of its heard time, the mix line says so with a `keep_line` dry-run call listing the ways to keep it up under a line.
- `end_on_fade` does not fire on a hard stop (0.1 s or less) placed within 0.1 s after a song onset, nor on an ending `check` or `fit_music` built (the Ring echo, or the fitted fade out).

## Placing sound

- Quiet open: few effects in the first 2 s. Impact finish: one hit on the final reveal or logo, then let it ring out. Length fits the action: a tap 0.05-0.5 s, a slam 0.3-1 s, a whoosh under 1 s.
- Sound only on visible actions: a tap, a swipe, a card landing, a cut to a new place; no sub hit on a dim or a fade. Pace it: calm promos 2 or 3 in 15 s; a music edit cut fast (median shot under 0.8 s) sounds each visible action on a song hit (`place_sounds {at:"all"}`, the next call when an edit's `sound:` line counts any).
- `silent_edit` (advice) counts the cuts a song plays over with no sound effect. Sound a few on the song's hits (hook, turn, payoff), heard but under it; `sfx_restraint` deletes decorative repeats. `place_sounds {at:"all"}` offers only designed moves and measured clip impacts, none on a cut-led edit: give each cut's time, `at:[{at:<cut s>, what:"<sound of the action>"}]`, not a whoosh on each (`inspect {targets:["cuts"]}`).
- By action, place_sounds picks by measured kind: a flash or impact gets a boom, a whip or zoom a whoosh as bright as the song, a glitch a glitch; never an interface pack sound, tone, voice, game, sci-fi or cartoon sound, or one file twice in a row.
- The receipt names each placed sound (`heard whoosh: airy swish`); a game, sci-fi or cartoon one nobody asked for gets a `sound:` note with the swap call.
- Effects under music: place_sounds sets the level from the song ({at:8.4, what:"door"} or {at:8.4, sound:"sfx:<id>"}), by kind (impact 0 LU under, whoosh 2, click 5), read at its own loudest window; by hand, volume 0.4-0.7. Name each in the board's `sound`.
- place_sounds turns a new sound down where the mix passes the limiter (-1 dBFS); the `peak:` clause gives the factor and new volume.
- At volume 2 and still short, `sounds.louder` gives a louder sound and the swap call.
- `what:"footstep"` and `what:"cloth"` are made in code (0.3 s). `what:` first takes an import of 10 s or less whose name or credit has every word, then the library; with neither, the refusal names the nearest kinds and the `inspire kind:"sounds"` call.

## A clip's own sounds

- `look source {layer}` and a found-clip import give each clip's sound: `-23.4 LUFS · voice heard 2.8-3.0 s, words not read` (file seconds) is voice whisper could not read; keep it with `keep_line {layer:"shot-3", from:5.4, to:7.3}` (`from`/`to` are scene seconds).
- With ggml-small.bin in ~/.kino/models/ (fetched once, 488 MB), look source reads other languages: `heard in Japanese (ja, p 0.86): "..." [gloss (machine, unverified): "..."] 1.9-2.9 s`. A gloss is whisper's English and can reverse the meaning.
- A clip sound that is not a line (a laugh, a door, steps): `keep_line {layer:"<clip>", sound:"laughter"}` keeps its own level; the music dips only if it would mask it. The readout lists the surest sound under 0.5 as `maybe laughter (0.43) 1.0-2.0 s`; the same call keeps it, with a note. A layer can keep a line and a sound: the line is leveled (`voiceLevel`), the sound plays at its own level (`Sound up` / `Sound down`).

## Sound: separating voice from background

- `isolate_voice` splits a layer's sound locally (nothing is uploaded). `keep:"voice"` (default), `"background"`, or `"both"`: the voice plus an audio layer `<layer>-background` you can turn down. A video keeps its picture. `amount` 0–1 keeps some background.
- It does not duck music: send `duck_audio` in the same edit (`duck[n].summary` when it ducks several layers).

```json
{"op":"add_layer","layerType":"video","name":"interview","properties":{"src":"/api/media/<interview>.mp4"}}
{"op":"isolate_voice","layer":"interview","keep":"both"}
{"op":"update_layer","layer":"interview-background","properties":{"volume":0.3}}
```
