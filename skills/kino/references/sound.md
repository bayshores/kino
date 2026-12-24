# Sound

Import a file first: `project {action:"import", file:"/absolute/path.m4a"}` answers its `src` and duration.

## Sound effects: finding and placing them

- Sources: the person's files first, else kino's CC0 effects: `library {topic:"sounds", search:"whoosh"}`, then `project {action:"import", file:"sfx:<id>"}`.
- Place each on an action the picture shows. `start` is when it plays (the action's frame, or 1-2 frames before a cut); give it `mediaSourceDuration` from the import.
- library {topic:"sounds", actions:true} lists the cut's visible actions, a sound each; edit {ops:[{op:"place_sounds", at:["a2","a5"]}]} lands each on its frame, under the song by kind (impact 0 LU, whoosh 2, tap 5).
- `at:"all"`: each action on a song hit (3 frames; others listed), the song pumped under hits, swelled into the top one.
- Past the limiter a new effect comes down to the room the rest of the mix leaves at that moment (receipt `peak:`); the song is never cut for it. `under` ignores ducks.
- A sound kino does not know is left out, the others are placed: the receipt names the nearest ids and the edit that places only the missing one.

```json
{"op":"add_layer","layerType":"audio","name":"buzz","properties":{"src":"/api/media/<id>.mp3","mediaSourceDuration":0.8,"volume":0.6},"start":3.2}
```

## Sound: volume, fades and ducking

- Video and audio layers have `volume`, 0 (silent) to 4 (+12 dB; 1 is unchanged). Animate it with `from`/`to` `{volume}` (or plain numbers: `property:"volume", from:1, to:0.2`; `update_animation` too): fade in `kind:"in"` from 0, fade out `kind:"out"` to 0. A `linear` fade to or from 0 is equal power (a crossfade holds).
- `duck_audio` dips music under the `under` layers (voices): by default 9 LU under the voice as measured, a transcribed voice for its words. List every voice-over in one `under`. A later `duck_audio` or `keep_line` adds its dips to the earlier ones; `duck_audio` leaves lines `keep_line` kept as they are (receipt `keptLines`), and `replace:true` rebuilds those too. Several layers in one edit: `duck` is a list of reports (`duck[0].summary`). Depth, fades and section cues: `library {topic:"op", name:"duck_audio"}`. Without `to` each dip gets its own depth from its voices and the music under it: within 8 dB over 2 s unless a line needs more to stay 6 LU over the music; a line already 6 LU over gets none (`to:<volume>` dips it anyway). The music comes back between lines 0.3 s or more apart. A dip crossing the song's drop ends on it; the receipt's `payoff` gives the rise, or the line's level over the song at the drop and the volume that lifts it 6 LU over. Without `to` or `fadeUp`, lines 3 s apart or less that a dip per line would churn share one dip (receipt `joined`).
- Fade out after the last dip: an animation starting inside a dip takes over.
- `highpass` (Hz; 0 or 20 is off) cuts the bass as `lowpass` cuts the highs and animates the same (bass out before a hit).
- Edit the song: `song_move {layer, move, at}` (gap, stutter, reverse, muffle, tape_stop, echo_out); `move:"auto"` picks up to 4. Later ops in the edit may name its pieces (`song-part-N`).

```json
{"op":"add_layer","layerType":"audio","name":"music","properties":{"src":"/api/media/<music>.m4a"}}
{"op":"add_layer","layerType":"audio","name":"voice","properties":{"src":"/api/media/<voice>.m4a","mediaSourceDuration":2},"start":2}
{"op":"add_animation","layer":"music","animation":{"kind":"in","start":0,"duration":1,"from":{"volume":0},"to":{"volume":1}}}
{"op":"add_animation","layer":"music","animation":{"kind":"out","start":5,"duration":1,"from":{"volume":1},"to":{"volume":0}}}
{"op":"add_animation","layer":"music","animation":{"kind":"in","start":1,"duration":2,"easing":"ease-in","from":{"lowpass":400},"to":{"lowpass":20000}}}
{"op":"duck_audio","layer":"music","under":["voice"]}
```

## Sound: the mix line and its fix

- `check {fix:"auto"}` measures each layer alone at a limiter place and turns down the sound effects over the song first (to half at most), and the song only by what is left; with no effect there, only the loudest cause (a loud word; within 1 dB a clip goes before the song) by its own `xN`; a `keep_line` line keeps its level. A short clip is turned down whole, a long one dips only over the place (0.05 s Peak down / Peak up ramps); a layer whose volume moves there gets a dip that follows its curve.
- With `rules:[...]` the fix turns the mix down only when `"mix"` is among them (`rules:["mix"]` for the mix alone). The `mix fix:` line gives LUFS and true peak before and after and ends 'turned down at N of M places; left: K places, worst ...; clears the rest: <call>'. Send that call: it names `check {fix:"auto"}` only when a rerun reaches the worst place, else it is one edit that dips the song there only.
- Plain check's mix line gives LUFS before the limiter and, in parentheses, after it (the file's level at `"off"`), and ends 'check {fix:"auto"} turns down N of M places; the rest: <edit>'.
- A song comes down whole (one `update_layer` volume by the lowest factor any place needs) only when its limiter places cover over 50% of its heard time. Under that it is never lowered whole: its dips stay, dips that would churn (`volume_churn`) join into one, and places it cannot dip without churning are 'not applied' with their `xN`.
- Also 'not applied': a layer none of whose Volume animations starts or ends at its volume. Where `mix:` says `"auto"` adds a gain so the limiter never works, nothing needs fixing.
- The `cue:` and `ending:` lines after the mix line: sound-library reference ("Song cues and ending").

## Sound: music as structure

- Place a song with `fit_music {layer}`, not a typed offset: it plays one unbroken stretch of the song, its heaviest drop on the spine's payoff (or `payoff`) and sets the rhythm from a steady beat. A payoff that leaves the drop under 4 bars is kept, with a note. Its notes say where the turn and end fit. Then `duck_audio`. `recut:true` re-arranges in 4-bar groups.
- A drawn video without speech or filmed sound: `fit_music {layer, payoff, plan:"phrases"}` first. The song starts on a phrase, plays whole bars untouched and ends on its own last chord, with one join at most. The picture follows it: its length and speed change a little (86% to 116%), and sound effects and marks move along. Its notes offer other cuts as `drop:<s>`. Run it again to fit anew; another plan puts the picture's own timing back. Check the length first when it is fixed (a 15 s ad).
- With no `end` the song's ending sets the video's: a phrase end up to 0.25 s before the scene end is taken (the scene end moves there, cue `song-end-<n>`), else the song's last hit (a bar line 0.3 to 1.2 s before the end, else a beat) fades to the end (cue `song-ring-<n>`), which sounds cut: send the edit on `check`'s `ending:` line, which lets that hit echo. The receipt's `ending` gives the video time, song second, kind and the frames the scene end moved or would need to; `board {music}` notes end with the same `; ending: ...`. With `end` the scene end stays: the song's own ending counts within 2 bars of it, else a 1 to 2 bar fade.
- fit_music with no payoff puts the drop where it plays the most whole 4-bar groups its section holds, 45% or more in; too short for a group, the receipt names the payoff that gives one.
- `music.sections` lists sections and seams, weight 0 to 1; cues `song-drop-1`, `song-dropout-`, `song-return-`, `song-vocal-in-`, `song-switch-` mark them where heard.

```json
{"op":"add_layer","layerType":"audio","name":"song","properties":{"src":"/api/media/<song>.m4a"}}
{"op":"fit_music","layer":"song","payoff":8}
```

## Cleaning a voiceover

Cut the slips out of a voiceover, then caption the rest (local whisper.cpp). `library {topic:"rules", name:"speech"}` has every rule.

1. `inspect {targets:["speech:<layer>"]}` lists the words as `index:word start` (scene seconds) and a flags line: `repeat`, `filler` (um, uh), `maybe` ("like": cut only if it is not meant), `unclear` (sound with no word), `low` (unsure words: check the spelling) and `pause`. `‖1.2` marks a pause that long. `speech:<layer>[file]`: the whole file in file seconds.
2. `cut_speech {layer, words:[indices]}` cuts those words (or `spans:[{from,to}]` in scene seconds). `pauses:0.4` shortens every pause over 0.4 s. The voice becomes pieces (`<name>`, `<name>-2` …) back to back with join fades; everything after a cut moves earlier (`ripple:false`: only the voice). Indices never change: cut more by them. A talking video morphs over each join in the render (preview and look: a dissolve; `morph:0.5`, `morph:false`). Undo: `restore:[indices]` or `restore:"all"`.
3. `add_captions {speech:"<layer>", fix:{"heard":"meant"}}` captions the words the voice plays now (no um/uh), correcting misheard names. Caption after cutting.
4. `check` transcribes every heard layer once. `speech_cut` gates a clip that starts or ends inside a word or mid-sentence; the fix moves the edge to the sentence end or start (a deliberate cut: `waive_check`). Warnings: `speech_fragment`, `mute_word`, `music_hard_stop`, `end_on_fade`, `no_music` (soundtrack.md); measured: `voice_under_bed` (a line under 6 LU over the beds), `voice_level_spread`, `bed_jump` (J-cut the new bed 0.5 s early), `volume_churn` (hold one level). The render cleans and levels lines to -16 LUFS (`voiceCleanup:false` skips it). `inspect {targets:["cuts"]}` lists cuts and the words near them. A waiver on a layer lapses when its file changes.

```json
{"tool":"edit","ops":[{"op":"add_layer","layerType":"audio","name":"vo","properties":{"src":"/api/media/<voiceover>.wav"}}]}
{"tool":"inspect","targets":["speech:vo"]}
{"tool":"edit","ops":[{"op":"cut_speech","layer":"vo","words":[1,2,5],"pauses":0.4},{"op":"add_captions","speech":"vo","fix":{"Acmes":"Acme"}}]}
```
