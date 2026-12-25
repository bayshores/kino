---
name: kino
description: Makes and edits motion videos with kino, a local motion design engine (promos, ads, social clips, explainers, logo stings, animated text, captions, music cut to the beat) and renders them to MP4, GIF, PNG or Lottie. Use when asked to make, change, check or render a video, animation or motion graphic, or when kino's tools or the `kino` command are available.
---

# kino

## The 5-Step Cinema Workflow (First-Try Right)

Build footage-led videos cleanly on the first pass with zero gate-retry loops. Every answer ends with `next:` (long ones open with it): send it as is, filling `<slots>`.

1. **Import all media & read the Pre-Action Cheat Sheet**
   Create/open the project and import every video clip and audio file (`project {action:"import"}`). Call `status`, `notes {action:"brief", ask:"<their request>"}`, and `look {mode:"source"}` to read the Pre-Action Cheat Sheet: usable non-static clip spans, safe-zone framing hints, spoken word boundaries, and guaranteed-contrast palette/font tokens before placing a single layer.
2. **Study 2 vetted references into `RefDna`**
   Search (`library {topic:"inspire", search:"..."}`), skip `doubt:` and `same frames` slop, and save 2 high-`richnessScore` references in one call before the first build, the only time they count (`name:"save yt:<a> yt:<b>"`, `take:"<what you take from a> | <from b>"` in plain words; or a local file `name:"save /abs/path/edit.mp4"`). One that could not be downloaded is not saved: `next:` names another result. Saving runs a single 7-signal Vision + Oklab + OCR ink + serialized audio/CLAP pass and prints a compact `RefDna` readout ([inspire](references/inspire.md)).
3. **List 12 ideas, sketch the 4 kino draws, before any plan**
   The first idea is the one every other video has, so write it down first as `obvious` (its surface, its first second, how the words arrive) and use none of it. Your favorite is the one every other agent picks too, so chance chooses: `look {mode:"variants", obvious, ideas:[{name, on}, ...]}` takes 12 ideas in a line each (`on`: what it is made of and where) and `next:` holds the 4 to sketch. The same call with `ops` in each draws 2 to 8 whole ideas side by side, five moments each, and saves nothing: each is its words or footage plus a GPU program you write ([programs](references/programs.md)). The answers also deal angles (what causes it, where the viewer stands, what time does, what the words are made of) for a row that is thin. Read each row as a stranger: keep the one you would describe to a friend, sketch again when there is none ([ideas](references/ideas.md)). `notes {action:"tries", ideas:["V1","V3"]}` shows 2 to 4 to the person as clips; `edit {op:"pick_variant", variant:"V1"}` builds one.
   With music, first `edit {ops:[{op:"fit_music", layer:"<music>"}]}` (one clean stretch or phrase-locked 4-bar cuts), and `notes {action:"tries", kind:"sound"}` to audition 3 directions. The storyboard comes first for every briefed video of 8 s or more (briefed: `notes {action:"brief"}` saved something; with no brief saved nothing is refused), a drawn one too (unless `Settings -> Stops` allows it or sets another length): the first edit that adds a designed layer or an animation is refused until you save it (`{op:"board"}`), ask `notes {action:"checkpoint", id:"board"}` and have its answer (`notes {action:"wait", id}`).
4. **Build the idea, then the cut around it**
   Build the picked idea first: it is the video, the rest serves it.
   - Write its moves yourself: `add_animation {layer, effect:"program", code}` runs your own GPU program on the real pixels of footage or text (paint, simulation, particles, 3D surface). Read [programs](references/programs.md) first. After `depth {layer}` a clip or one photo is a space to work in: a lamp inside it with real shadows, a word standing in the street, a camera through it ([inside-a-shot](references/inside-a-shot.md)). `track` with one `surface` spot, then `pin`: your lettering, drawing or program lies on the road, wall or sign of a moving shot ([cutout](references/cutout.md)). Or leave the shot: `cut_out` its character and `stand` it in a hall or street you draw with `add_side`, with a camera moving through ([places](references/places.md)), or in a canyon, a flooded hall or a city of letters that one program makes solid, with sun, shade and haze ([drawn-places](references/drawn-places.md)). A real 3D object (a scanned statue, a skull, a car) goes in the same code: lit there, melted into letters, sliced, worn away or burst into dots ([models](references/models.md)). Or keep the shot and free its character: `cut_out {output:"background"}` gives the shot without them, so they can grow, repeat, leave late or fly through a word over it ([cutout](references/cutout.md)). `pose` makes one drawn or animated figure look up, wave or walk, by pins and bones on its picture ([pose](references/pose.md)). Catalog effects and named transitions are for support: every other kino video can have them too.
   - Let the picture change, not only move: a cut, a jump from an eye to the whole street, a new place, the light, a layer across the frame. A slow camera move over one picture for 4 s is one picture. `look {mode:"versus"}` counts new pictures a second beside your references and plays a stretch of both ([inspire](references/inspire.md)). Hold still where the story wants it.
   - Footage only: `compose {from:"dna", ref, footage:[...]}` makes a first assembly paced like the reference; then recut it for this story. `color_match {to:"dna", optics:true}` brings its grade, `set_font {from:"dna"}` a close font pair, `place_sounds {from:"dna"}` library sounds on the cuts. Write the sounds people notice with `make_sound` ([sound-code](references/sound-code.md)).
   - Fine-tune audio and motion directly on layers with J/L-cuts (`audioLead`/`audioTrail`), cinema `audioFx` (4-band EQ, FDN reverb, stereo delay, saturation, transient shaper, stereoWidth, midrange sidechain duck), `colorSpace:"linear-hdr"`, and optical transitions (`whip-pan`, `whip-zoom`, `whip-spin`, `subject-matte-wipe`, `film-burn`, `match-motion`).
5. **Review real frames/mix, clear Stops, and render**
   Inspect `look {mode:"review"}` and `look {mode:"versus"}` (structural DNA deltas + ready transfer ops), repair objective physical, legibility, or sync defects with `check {fix:"auto"}`, and honor any remaining `Settings -> Stops` (`rough`, `color`, `sound`) with `notes {action:"checkpoint", id:"<kind>"}` + `notes {action:"wait", id:"..."}`. Export with `render {action:"start", quality:"final", out:"<absolute folder>", wait:true}`. If it returns `stillRunning`, follow `next:` with `render {action:"wait", job:"..."}` (use `render {action:"queue"}` to list jobs; it never starts a new render).

```json
{"tool":"notes","action":"brief","ask":"30s launch film from my app clips and track"}
{"tool":"library","topic":"inspire","name":"save yt:sample00002","take":"pacing: short cuts, then one long hold"}
{"tool":"look","mode":"variants","ideas":[{"name":"the word rusts off the wall","ops":[{"op":"add_layer","layerType":"text","name":"word","properties":{"text":"TIDE","x":160,"y":330,"width":1600,"height":420,"fontSize":380}},{"op":"add_animation","layer":"word","effect":"program","code":"<WGSL>"}]},{"name":"<another>","ops":["<its ops>"]}]}
{"tool":"edit","ops":[{"op":"pick_variant","variant":"V1"}]}
{"tool":"edit","ops":[{"op":"compose","from":"dna","ref":"yt:sample00002","footage":["M1","M2","M3"]},{"op":"color_match","to":"dna","optics":true}]}
{"tool":"check","fix":"auto"}
{"tool":"look","mode":"versus"}
{"tool":"look","mode":"versus","from":6,"to":12}
{"tool":"render","action":"start","quality":"final","out":"/abs/out","wait":true}
```

## Tools

`mcp__kino__<verb>` (plugin: `mcp__plugin_kino_kino__<verb>`); CLI: `kino <verb> [action] --help`.

| Tool | Use |
|---|---|
| `status` | Project outline, Pre-Action Cheat Sheet, `direction:`, `step:`, plan, and inbox. Call first. |
| `edit {ops}` | Every change as a list of `{op, ...}` saved in one revision (DNA transfer, layers, FX, audio). |
| `check` | Objective physical, legibility, contrast, and sync defects with fix ops; `{fix:"auto"}` repairs safely. |
| `look` | Real frames: `review`, `versus` (DNA deltas), `variants` (whole `ideas`, or programs on a layer), `try`, `source`, `reference`, `sheet`, `changed`, `zoom`, `motion`. |
| `inspect {targets}` | Exact non-default fields, cues, cuts, or speech spans for up to 10 targets at once. |
| `render` | Export MP4/GIF/WebM/MOV/PNG/Lottie: `{action:"start", quality:"final", out:"<abs dir>", wait:true}`. |
| `library` | `inspire` (`RefDna`, shorts, YouTube SFX), `op` (fields), `fonts`, `moves`, `blocks`, `soundtrack`, `footage`, `guide`. |
| `history` | Turns and revisions; `{action:"revert", turn:"T3"}` undoes one turn cleanly. |
| `notes` | `brief`, `try` (`auto:true` sketches / `kind:"sound"` auditions), `set_plan`, `checkpoint`, `reply`, `ask`, `needs`. |
| `project` | `create`, `open`, `import` (clips, audio, fonts), `share`, `record` (the screen, or a web page or Mac app kino films by itself), `manage`. |

## Rules

- **Inbox & direction first**: Start with `status` and answer inbox notes first (`notes reply`). After compaction, restate `direction:` in one sentence and trust it over memory.
- **One scene = one video file**: `render` writes one file per scene; omit `scene` when there is only one.
- **No duplicate status calls**: Read each `edit` receipt instead of calling `status` again. `name` on `add_layer` is its ID (`layer:"title"`, `title.in`); short codes (`L3`, `s1`, `A2`) work too.
- **No footage or music yet?**: Find clips with `library {topic:"footage"}` or music with `library {topic:"soundtrack"}`, or ask the person via `notes {action:"needs"}` rather than inventing dark card placeholders.
- **The idea decides the shape**: No standard order (hook, three features, climax, end card) and no tour of devices. What people remember is made for this video, from its own subject (`ideas.md`); plain cuts and long holds carry the rest. A product film makes clear early what the product does, in its real screens.
- **No slop patterns or wildcard waivers**: Never draw fake browser/app/chat window cards, skeleton placeholder bars, dark-fog text openings before footage, boxed corner chapter pills over raw panning screen recordings, glowing text directly over busy UI screenshots without backdrop separation, unrequested purple fog clouds, or dark-void text monologues (`fake_ui_mockup`, `void_text_monologue`); never repeat slow Ken-Burns `scale` pushes across consecutive shots (`repetitive_motion`); and never run a bottom-corner subtitle treadmill (`monotone_caption_layout`). Use real imported screens/footage (`screen-detail`, `cut_out`) and saved `RefDna` references; never wildcard-waive (`target:"*"`) `off_beat` or craft errors.
- **No synthesized scratch SFX or blind song cuts**: Never make SFX WAVs in Python (write them with `make_sound`, which hears the picture and says what came out) or chop songs with manual Python scripts (`song_join_defect`, `mid_vocal_chop`, `uncredited_synth_sfx`). Use `fit_music`, `place_sounds {from:"dna"}`, `library {topic:"inspire", kind:"sounds"}`, and song-led mixing on dense tracks (`bpm >= 145` or loud masters).
- **Geometry & text**: `x`/`y` are top-left scene pixels; `scale` (`scaleX`/`scaleY`) and `rotation` pivot around layer center `(width/2, height/2)` by default unless `anchor` is set (never shift `x`/`y` to re-center a zoom). Colors are hex; text needs a fitting `width` and `height`.
- **Objective gates only**: Broken (unreadable, covered, frozen, cut-off voice, out of sync) blocks a final until fixed; worth a look (small, quick or near-edge text, a soft picture) blocks it once, then goes out on the receipt; taste never blocks. kino counts the tries: after 2 changes that did not clear it the person is asked to export anyway, so go on with a draft and do not repeat a fix.
- **Audio & J/L-cuts**: Keep clip audio with `keep_line {layer, sound:"..."}`, or shape J/L-cuts via `audioLead`/`audioTrail` and `audioFx` on video/audio layers.
- **No 4K or manual FFmpeg**: Never decode 4K or run FFmpeg manually; use `look {mode:"source"}` to inspect clips and `mark_subject` before cropping.
- **Inline motion & beat lock**: `add_layer` takes inline animations (`animations:[{preset:"preset-fade", start, duration}]`; `"mode":"out"` exits); beat-cued moves default to `Align::Land`.
- **Place by neighbor, not by pixel**: `add_layer {..., place:{below:"title", gap:24}}` (or `above`, `left_of`, `right_of`, `slot`; `offset:[x, y]` nudges) in place of `x`/`y`; kino measures. `snap` lines up a near miss the receipt names, if you want it.
- **Refused edits save nothing**: Send the receipt's `next:` call or `edit {retry:"E2", fix:{"3":{"easing":"smooth"}, "7":null}}`.
- **Stops & checkpoints**: Honor the person's `Settings -> Stops` (`board`, `rough`, `color`, `sound`). Pause with `notes {action:"checkpoint", id:"<kind>"}`, tell them in one line, and call `notes {action:"wait", id:"C1"}`. Only when your task says nobody can answer, `notes answer` with that line as `words` and `read_as:"no_person"` goes on: the stop then reads "not seen by a person", never approved, and your last message says so ([stops](references/stops.md)). Never dodge checkpoints with `quality:"draft"` (drafts are capped to half-size previews and must not be delivered as finished).
- **Approvals & holds**: `{status:"awaiting_approval", id:"Q1"}`: tell the person and go on with the rest; a chat yes goes in `notes answer`, but deletes, overwrites, share links, extra agents and "export anyway" need their own click. `{held:true}`: wait; only they end it. In Auto mode (only the person switches it) long finals, large imports, scene deletes and stops go on by themselves: say "allowed by Auto mode", never "approved" ([dashboard](references/dashboard.md)).
- **In-app questions**: `{status:"waiting_for_you", id:"C1"}`: the person answers in the kino app; tell them in one line, then `notes {action:"wait", id:"C1"}`.
- **Render queue & timeouts**: `render {action:"queue"}` lists jobs (it never starts a duplicate). If `render {action:"start", wait:true}` returns `stillRunning`, call `render {action:"wait", job:"<id>"}` instead of restarting.

## First-Try Right checklist

- Imported all clips and audio before sketching or composing (`look {mode:"source"}` shows every clip).
- Studied 2 vetted references (no `doubt:` or `same frames` slop) and compared at least 4 ideas as frames before building.
- The moment people remember is a picture you wrote for this subject, with a sound you wrote for it, and would not fit another film.
- Saw the stretch furthest under the reference run beside it (`look {mode:"versus", from, to}`) and changed it, or can say why the story holds there.
- Reviewed `look {mode:"review"}` and `look {mode:"versus"}` and cleared all objective `check` defects before final export.

## References

- [fields](references/fields.md): every `edit` op and field; [edits](references/edits.md): refusals and fonts.
- [inspire](references/inspire.md): `RefDna` extraction, slop vetting, `look versus`, and 1-call transfer ops.
- [building-blocks](references/building-blocks.md): `compose`, recipes, formats; [moves](references/moves.md): optical transitions and moves.
- [media](references/media.md): imports, cuts, speed, B-roll; [match-cuts](references/match-cuts.md): one shot carrying into the next; [framing](references/framing.md): crops; [screens](references/screens.md): UI; [recording](references/recording.md): record the screen, film the person's app (a web page or a Mac app), sync.
- [sound-code](references/sound-code.md): `make_sound`, a sound you write as code that follows the picture. [sound](references/sound.md): DSP rack, ducking, voiceover; [library](references/sound-library.md): SFX, music; [lines](references/lines.md); [lip-sync](references/lip-sync.md): a drawn character's mouth to a voice; [captions-beats-sequences](references/captions-beats-sequences.md).
- [programs](references/programs.md), [programs-3d](references/programs-3d.md), [programs-more](references/programs-more.md), [programs-examples](references/programs-examples.md), [data-lists](references/data-lists.md) (one table of events for picture and sound, code several programs share), [inside-a-shot](references/inside-a-shot.md) (relight a shot, stand words in it, fly through a photo), [places](references/places.md) (floors and walls you draw, figures standing in them, `fly_to` a screen and on into its scene, `shoot` it from spots kino finds), [bent-time](references/bent-time.md) (freeze, slow or replay a whole scene while its cameras go on), [drawn-places](references/drawn-places.md) (one program makes a solid place the camera flies through), [loops](references/loops.md) (a film that starts again and nobody sees where; one program for a whole film), [models](references/models.md) (a .glb as a solid or as dots): write your own effects, simulations, liquids, particles, 3D letters, surfaces and transitions in WGSL; try 2 to 24 on one layer (`look {mode:"variants", layer, programs}`) and pick one.
- [color](references/color.md): linear-HDR, Oklab grades; [cutout](references/cutout.md): point at any person, thing or part of one to cut it out, recolor or remove it; track, pin; [tilt](references/tilt.md): 3D; [behaviors](references/behaviors.md).
- [blur](references/blur.md), [light](references/light.md), [particles](references/particles.md), [drawing](references/drawing.md); [scripts](references/script-layers.md): [3D](references/script-3d.md), [Rive](references/rive.md).
- [check-and-look](references/check-and-look.md): findings and review; [motion](references/motion.md); [taste](references/taste.md); [lettering](references/lettering.md).
- [direction](references/direction.md): brief; [storyboard](references/storyboard.md); [stops](references/stops.md); [controls](references/controls.md); [dashboard](references/dashboard.md).
- [ideas](references/ideas.md), [spine](references/spine.md), [techniques](references/techniques.md), [needs](references/needs.md), [viewer](references/viewer.md), [critique](references/critique.md), [realism](references/realism.md) (what gives added things away); [blind-row](references/blind-row.md): six who do not know pick your picture out of real ones.
- [render](references/render.md): export; found [songs](references/soundtrack.md), [footage](references/footage.md), [clips](references/clips.md); [workspace](references/workspace.md).
