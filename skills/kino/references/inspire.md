# Inspire (`RefDna` Extraction & Transfer)

How kino studies real edits and transfers their directing craft into your footage. kino searches YouTube via `yt-dlp` (no account or cookies) or reads a local file (`name:"save /abs/path/edit.mp4"` -> `file:<hash>`), measures a 360p copy of the first 90 s in one low-priority pass, deletes the temp clip, and caches versioned `RefDna` in `<data>/inspire/dna/` (bounded LRU). Songs: `library {topic:"soundtrack"}`.

## What `RefDna` extracts

Saving or measuring a reference runs a single <=640p 12 fps Vision pass plus an immediate serialized audio pass (never deferred to `check`):

- **7 Apple Vision signals (`kino-measure.swift`, Mac)**:
  1. `FLOW` (12 fps): per-frame similarity `(tx, ty, scale, rot)` + per-shot `CameraCurveDna` (`static`, `push`, `pull`, `pan`, `whip`, `handheld`, `speed-ramp`) and cut transition classification (`hard-cut`, `cut-in-motion`, `dip-black`, `flash`, `dissolve`, `whip-pan`, `zoom-through`, `mask-wipe`, `match-cut`).
  2. `TEXT` (4 fps): tracked on-screen text lines, share, holds, and reveal style.
  3. `SALIENCY`, `FACES`, `PEOPLE`, `FOREGROUND` (shot midpoints + 1 fps fill, capped at <=120 keyframes): shot scale (`ECU`/`CU`/`MS`/`WS`), subject framing, eye-trace continuity, and graphic-vs-footage ratio.
  4. `PRINT` (shot midpoints and cut boundaries): feature-print cosine similarity for match-cuts and continuity.
- **Oklab 3-band `GradeDna` & optics**: shadow/midtone/highlight Oklab `(L, a, b)`, chroma, contrast, split-tone hue, polarity (`dark`/`light`/`chromatic`/`neutral`), per-act tints, softness, halation, and film grain.
- **OCR ink-font geometry (`TypeDna`)**: measures ink crops from reference strips (height fraction, weight, width, contrast, case, anchor zone, backdrop style, dominant reveal, hold median) and matches all 41 open-foundry faces in `assets/foundry-fonts.json`, rotating away from recent `HouseMemory` families.
- **Serialized audio, J/L-cuts & CLAP accents (`SoundDna`)**: runs during `save`, extracting BPM, beat grid, cut-to-beat lock ratio and median `beatPhaseMs`, pre-drop silence dropout, Whisper J/L-cut `jlLeadMs`/`jlTrailMs`, integrated LUFS/dynamic range, Apple SoundAnalysis labels, and up to 8 cut-aligned transient accents with optional 512-d CLAP prototype vectors.

## Slop vetting & ranking (`doubt:`, `richnessScore`)

- **Static-loop detection**: `kino_ml::embeddings::same_frames` (SigLIP cosine >= 0.90, with deterministic spatial fallback when weights are absent) flags stills and AI loops as `doubt: same frames (static loop)`.
- **Slop flags & ranking**: Generic title, maker, template, stock, duration, or talking-head/commentary tells (`reaction`, `reacts to`, `unboxing`, `first impressions`, `podcast`, `interview`, `walkthrough`, `screen recording`, `top 10`, `tier list`, `full keynote`, `explained`) add `doubt:` warnings, as do review, how-to and list or "vs" titles and channel names (not titles that say trailer, teaser, official or ad). Tight `20-95s` launch-film/trailer/reel craft candidates rank first by `richnessScore`, `doubt:` penalties strictly dominate boosts, and active novelty repulsion steers away from recent `HouseMemory` DNA vectors.
- **Edits before raw clips**: a search reads 20 rows and lists the best 5 (`limit` up to 10): the search's words, edit words in the title (edit, trailer, launch film), views, length, and measured cuts of videos kino knows. Live or raw recordings, lessons about editing and one long take get a `doubt:`. Lines show a short name and the maker; `title` in the data is the original.
- `yt-dlp` missing: the search explains how to install it (`KINO_YTDLP`); downloads use deno, node, or bun (`KINO_YTDLP_JS`).

## Search, save & compact `RefDna` readout

- `library {topic:"inspire", search:"product launch edit"}` searches and scores candidates (`yt:<id>`, `richnessScore`, `doubt:`). `library {topic:"inspire"}` lists project searches and saved refs.
- Two in one call, before the first build (later saves do not count): `library {topic:"inspire", name:"save yt:<a> yt:<b>", take:"<from a> | <from b>"}`. `take` says in plain words what your edit takes from each; kino files it under structure, pacing, type, color, transitions or sound (or start it with one or more: "pacing, sound: ..."), and the checks, versus and the loudness target compare your film with it on those parts only. A video that could not be downloaded is not saved (`reference_unavailable`, `next:` names another result).
- `library {topic:"inspire", name:"save yt:<id>", take}` (or `name:"save yt:<id> as launch"`, `name:"save /abs/path/edit.mp4"`, `"unsave yt:..."`, `"measure yt:..."`, `"copy <project>"`) extracts and caches `RefDna` (and backfills it from cached strips/cuts/fingerprint/heard if missing so `save` never silently skips DNA), returning a compact summary (~250-850 tokens) without raw shot arrays or 512-d vectors:
  - Hook anatomy (`0-3.5s` cut count and opening shot sequence), pacing `cv` contrast label (`high-contrast bursts & holds`, `varied rhythm`, or `WARNING: monotonous pacing`), and min/p50/max shot durations.
  - Chronological storyboard recipe (up to 6 structural shots with `start-end [scale/camera via transition]`).
  - Typography layout (`anchor_zone`, `backdrop_style`, `lowercase_share`) plus up to 4 deduplicated OCR text beats (`@t "line"`).
  - Synthesized `steal:` / `caution:` craft diagnosis highlighting borrowable traits and warning against flat pacing, low camera variety, or low richness.
- `look {mode:"reference", ref, t?}` shows 6-frame 240 px motion strips around cuts/peaks (up to 24 strips, `page` 1, 2, ...) alongside the DNA summary.
- `borrow_rhythm {ref, seed?, order?, fit?}` projects reference cut timing onto cue marks `rhythm-1`, ... (`at:"cue:rhythm-3"`) with anti-copy timing variation (`order:"exact"` keeps raw timing).

```json
{"tool":"library","topic":"inspire","search":"fast editorial launch film"}
{"tool":"library","topic":"inspire","name":"save yt:sample00002","take":"pacing: short cuts, then one long hold"}
{"tool":"look","mode":"reference","ref":"yt:sample00002","t":2}
```

## Structural `look {mode:"versus"}` deltas

`look {mode:"versus"}` compares your edit directly against saved `RefDna` across structural craft axes:

- **Pacing, hook & contrast**: your `cuts/10s`, median shot length, `0-3.5s` hook cut count, and `shot_len_cv` vs the reference's hook, pacing contrast, and act-by-act arc.
- **Camera motion variety**: counts slow scale-only drags vs 3D `rotateX`/`rotateY` tilts vs `< 0.45s` fast snaps vs static holds on visual media layers, flagging repetitive slow zoom drift against the reference's camera distribution.
- **Framing, graphics & typography layout**: your graphic ratio and full-bleed title cards vs corner-clustered captions compared with the reference's shot-scale mix, `TextCard` share, `anchor_zone`, `backdrop_style`, and optical transitions.
- **Oklab palette, optics & sound lock**: polarity, `L`, chroma, contrast deltas (`dL`, `dC`, `dK`), halation/grain, reference BPM, beat-lock ratio, beat phase ms, J/L-cut lead/trail ms vs your J/L layer count, and accent count.
- **New pictures a second**: how often the whole frame really changes (a cut, a place, a size, the light), per stretch, beside each reference saved for its pacing. A slow camera move over one picture counts as none. `next:` opens the stretch furthest under the reference.
- `look {mode:"versus", from:6, to:12, ref:"<name>@20"}` runs both films in rows, 6 tiles a second, up to 8 s. Without `@`, theirs starts at its busiest stretch. Name what each new picture of theirs changes, then change that in yours.
- Every `look versus` reply ends with ready 1-call transfer ops tailored to the largest structural gaps.

## 1-call executable transfer ops

Apply studied `RefDna` directly to your imported footage in one `edit` call (all fold into existing ops):

- `compose {from:"dna", ref?, footage:[...], optics?:true}`: compiles `DirectionDna` onto your clips and music (act-to-music projection, phrase contrast `CV >= 0.45`, anti-copy cut offsets, unused-clip casting by scale/motion/face/luma, `colorSpace:"linear-hdr"` + optical finish, cubic-bezier camera curves, optical transitions, J/L-cuts `audioLead`/`audioTrail`, WCAG >= 4.5:1 safe-zone kinetic type, pre-drop dropouts, and `Align::Land` SFX). It takes no `voice`: `compose {footage, voice}` cuts to one.
- `color_match {to:"dna"|"yt:<id>"|"file:<hash>", optics?:true}` (alias `match_color`): solves Oklab 3-band lift/gamma/gain with <=8 deg skin-hue protection and optional `linear-hdr` grain, halation, and highlight rolloff.
- `set_font {from:"dna", ref?, layers?}`: picks an ink-matched open-foundry display/body pair from `assets/foundry-fonts.json`, skipping recently used families.
- `place_sounds {from:"dna", ref?}`: queries local and inspired SFX by 512-d CLAP prototype vectors (excluding game-UI packs), imports the picked ones into the media library with their credit, placing layered `Align::Land` hits and pre-drop music dropouts/swells.

```json
{"tool":"edit","ops":[{"op":"compose","from":"dna","ref":"yt:sample00002","footage":["M1","M2","M3"]},{"op":"color_match","to":"dna","optics":true},{"op":"set_font","from":"dna"},{"op":"place_sounds","from":"dna"}]}
```

## Short vertical edits & YouTube SFX

- **Shorts (`kind:"shorts"`)**: `library {topic:"inspire", search:"app launch motion", kind:"shorts", count:6}` searches YouTube Shorts and <=60 s clips (`Short 9:16` marks vertical cuts).
- **Sound effects (`kind:"sounds"`)**: `library {topic:"inspire", search:"soft camera shutter paper slide", kind:"sounds"}` finds <=60 s SFX, filters out packs/memes, measures onsets/LUFS + 512-d CLAP embeddings, and ranks by text-audio match and taste (`name:"sounds 3"`): the person's "use" counts in every video, a "no" only in the video where they said it. Import chosen SFX with `project {action:"import", file:"yt:<id>"}` (credit kept in metadata); `name:"forget 3"` clears a search from the project.
