# Edit op fields

Every `edit` op on one line: `?` marks a field you may leave out, `|` a choice. One scene needs no `scene`. `library {topic:"op", name}` gives an op's full rules and an example that works.
Keep in sync with kino's agent operations (checked by `cargo test -p kino-cli --test cli_tests`).

Contents: Building blocks · Layers · Layout · Text · Animations · Scenes · Components · Media, sound, captions and cues · Project, copies and data · Other

## Building blocks

- `compose {from?:"dna", ref?, optics?, footage:[media or {media, in?, out?}], music?, voice?, treatment?: calm|story|punchy|loud, pace?: promo|velocity, accents?, cards?, cardGap?, lines?, duration?, format?, seed?, title?, end?} or {format?, duration?, look?, brand?, feel?, type?: promo|ad|clip|explainer|sting|other, seed?, fps?, reduced?, beats:[{recipe, copy or its fields, media?, dur?, slot?, transition?: whip-pan|whip-zoom|whip-spin|subject-matte-wipe|film-burn|match-motion|...|{type:"program", code, params?, duration?}, program?: {code, params?, inputs?, models?, start?, duration?}, id?, seed?, hero?, region?}], scene?, id?, name?}`
- `recipe {name, scene?, id?, at?, dur?, slot?, copy or its fields (text, sub, …), media?, look?, brand?, feel?, seed?, align?, enter?, uppercase?, hero?, box?, color?, corner?, role?, reduced?}`
- `transition {name:"program", code, params?, data?, models?, out, in, scene?, id?, at?, dur?:0.8}` (your own GPU program between two layers, clips or recipes: programs reference)
- `move {name: whip-pan|whip-zoom|whip-spin|subject-matte-wipe|film-burn|match-motion|<move>, at, align?: land|start|center, dur?, scene?, id?, seed?, reduced?, look?, brand?, …its fields}`
- `set_brand {name, colors?: {bg, surface, text, accent, accent2}, fonts?: [{family, weight?}] (headlines, then body), logos?: [{media}|{text}], motion?: snappy|smooth|calm}`
- `remove_brand {name}`
- `set_cue {name, at | layer, media}`
- `remove_cue {name}`
- `variants {scene, vary?:"layout"|"timing"|"look"|"deck"|"format", count?, formats?}`
- `apply_look {look, scene?}`
- `deal_deck {count?:3, tags?: [word], exclude?: [card], maxLoud?:1, seed?}` (names treatment cards to build with; changes nothing)
- `compose_footage {footage:[media or {media, in?, out?}], ...}` (the same as `compose` with footage)
- `pick_variant {scene | variant:"V7", sheet?}` (a scene variant, an idea from `look {mode:"variants", ideas}`, or a program from `look {mode:"variants", layer, programs}`, or grown by kino with `programs:[{"grow":true, count:8}]`)
- `make_template {scene, intro?, outro?, fields?: [{name, layer, property}]}`
- `use_template {template, id?, name?, values?: {field: value}, duration?}`

## Layers

Coordinates: `x`/`y` are top-left scene pixels; `scaleX`/`scaleY` (`scale`) and `rotation` pivot around layer center `(width/2, height/2)` unless `anchor` is set (never offset `x`/`y` to re-center a zoom).

- `add_layer {scene?, layerType: rectangle|ellipse|star|text|image|video|path|group|audio|component|script|camera, place?: {below|above|left_of|right_of: <layer> | slot, gap?, align?, offset?}, properties: {…, z?, camera?: {fovDeg?, focalLengthMm?, focusDistance?, apertureFstop?, dofStrength?, panDeg?, tiltDeg?, rollDeg?, handheldShake?, handheldFreqHz?}, material?: extrude|chrome|glass|ink-bleed|{kind, depthPx?, bevelPx?, lightAngleDeg?, roughness?, metallic?, refraction?, tint?, intensity?}, procedural?: {preset: liquid-metal|optical-caustics|kinetic-halftone|volumetric-haze|chromatic-ribbon, speed?, scale?, detail?, contrast?, seed?, colorA?, colorB?, colorC?, intensity?}, textPath?: {kind: arc|wave|circle|bezier, radius?, amplitude?, frequency?, offset?, alignToTangent?, points?}, depthCut?: {zThreshold?, feather?, invert?, dofFromDepth?, mediaLayerId?}, stemMix?: {vocalsDb?, drumsDb?, bassDb?, otherDb?, duckVocalsUnderVoiceDb?, drumDropoutWindows?}, mediaInterpolation?: nearest|blend|flow, audioLead?, audioTrail?, audioFx?: {eq?, reverb?, delay?, saturation?, transient?, stereoWidth?, sidechain?}}, animations?, start?, duration? | end?}` (`stand?: {on, shadow?, color?, soft?, fallX?, fallY?, mirror?, mirrorBlur?}` and `flat?: true` (a camera layer leaves it alone) belong to a place: [places](places.md); `start` with `duration` or `end`: the seconds the layer is on screen or heard; `mediaOffset`: the second of its file a clip starts from; `z` is depth for a camera layer, drawing order is `reorder_layer`; `letterSpacing` is a percentage of the font size, not pixels: 5 on a 200 px word is 10 px after every letter)
- `update_layer {scene?, layer, start?, duration? | end?, properties: {…, z?, camera?, material?, procedural?, textPath?, depthCut?, stemMix?, mediaInterpolation?, mediaFreeze?: none|first|last|both (hold an end frame past the clip), audioLead?, audioTrail?, audioFx?, role? (a sound: music|sfx)}}` (`start`, `duration`: when it is on screen, or when a clip plays; `mediaOffset`: the second of its file a clip starts from; what started or ended with it moves along; `letterSpacing` is a percentage of the font size, not pixels)
- `update_layers {scene?, layers, properties}`
- `delete_layer {scene?, layer}`
- `duplicate_layers {layers, offset?:24, count?:1..50, layout?:line|grid|radial, spacing?:{x,y}, columns?, radius?, stagger?:s, at?:[s or "cue:x"], withMoves?:true, vary?:{key:[first,last] or one per place}}`
- `convert_to_shape {scene?, layer}`
- `outline_text {scene?, layer}`
- `group_layers {scene?, layers, name?, groupId?}` (`add_layer {layerType:"group", children:[...]}` is the same)
- `ungroup_layer {scene?, layer}`
- `create_mask {scene?, layers, maskLayerId?, name?, groupId?, maskInvert?, maskMode?}`
- `remove_mask {scene?, layer}`
- `reorder_layer {scene?, layer | layers, to: front|back|forward|backward|<number, 0 is the bottom> | above: <layer> | below: <layer>}` (several layers keep their own order)
- `move_layers {scene?, layers, position, referenceId? | parent?, mask?}`
- `set_layer_flags {scene?, layers, visible?, locked?}`
- `multi_transform {layers, action:{kind:"move",dx,dy}|{kind:"scale",scaleX,scaleY,anchor?,keepAspect?}|{kind:"rotate",degrees}}`
- `import_svg {svg,name?,x?,y?}`

## Layout

- `place {layers, below|above|left_of|right_of: <layer>, gap?, align?: start|center|end, offset?: [x, y]} or {layers, slot, align?: left|center|right, valign?: top|middle|bottom, offset?} or {layers, on: mouth|eyes|between-eyes|face|above-head, of: <video layer>, at?, offset?: [x, y] (% of the face box), gap? (above-head)}`
- `align {layers, to: left|center|right|top|middle|bottom (or a list of two), within?: safe|frame|<slot>|<layer>}`
- `snap {layers, to?: auto|<layer>, reach?}`
- `distribute {layers, axis?: x|y, within?}`
- `stack {layers, direction?: down|right, gap?, slot?, align?: start|center|end}`
- `fit {layers, into?: safe|frame|<slot>|<layer>}`
- `align_layers {scene?, layers, align}`

## Text

- `set_font {layers, family, weight?, style?} or {from:"dna", ref?, layers?, scene?}`
- `style_text_range {scene?, layer, start?, end? | text?, style}`
- `apply_text_effect {name,layers,time?:0}`

## Animations

An `easing` is a name (CSS `ease-in-out`, `easeOutCubic`, `backOut`), `cubic-bezier(0.2, 0.8, 0.2, 1)` or `[x1, y1, x2, y2]`: `library {topic:"easings"}`.

- `add_animation {scene?, layer, preset, start?, mode?, parameters?, duration?, easing?, spring?: {stiffness?, damping?, mass?, initialVelocity?}, intensity?, unit?, stagger?, anchor?, ...} or {scene?, layer, animation} or {scene?, layer, from?, to? (incl. fontWght|fontWdth|fontOpsz|fontSlnt; scaleX/scaleY and rotation pivot around layer center (width/2, height/2) unless anchor is set; clipTime: the file second a video shows), keys?, easing?, spring?} or {scene?, layer, effect:"program", code:"<WGSL you write>", params?: {setting: value}, to?: {setting: value}, inputs?: {name: layer}, models?: {name: 3D media}, data?: [list] | {name: list | rows}, start?, duration?, hold?, easing?}` (a preset from `library {topic:"presets"}`, a motion spelled with from, to or keys, or a program you write: [programs](programs.md), with 3D objects in it: [models](models.md); `start` is scene seconds, or `"layer+0.4"` from when the layer comes on (left out: when it comes on); `scale` sets both scaleX and scaleY; a number that counts: `animation:{kind:"counter", from, to}` on one text layer, `library {topic:"op", name:"counter"}`)
- `update_animation {scene?, layer, animation, properties}` (or its fields straight in the op: `{layer, animation, start:"layer+0.4", duration:1}`)
- `update_animations {scene?, animationIds, properties}`
- `delete_animation {scene?, layer, animation, pair?}`
- `rename_animation {scene?, animation, name, layer?}`
- `stagger_animations {scene?, items, delay, order?, seed?}`
- `group_animations {scene?, animationIds, name?}`
- `ungroup_animations {scene?, animationIds}`
- `duplicate_animations {scene?, animationIds}`
- `convert_to_actions {scene?, animationIds}`
- `copy_animations {fromProject?,fromScene?,sourceAnimations,layers,time?:0}`
- `apply_easing {name,animationIds}`

## Scenes

- `add_scene {properties: {id?, name, width: 1 to 65536 px, height: 1 to 65536 px, duration: seconds, background: "#RRGGBB", colorSpace?: srgb|linear-hdr, layers?, ...}}`
- `update_scene {scene?, properties: {name?, width?: 1 to 65536 px, height?: 1 to 65536 px, duration?: seconds, background?: "#RRGGBB", backgroundEnabled?: bool, finish?: true|false|{grain?, blackLift?, halation?, vignette?, soften?, haze?: each 0 to 1}, letterbox?: 1.2 to 6 or false, shutterAngle?: 0 to 360 degrees, rests?: [{at, until}], drift?, colorSpace?: srgb|linear-hdr}}`
- `duplicate_scene {scene}`
- `delete_scene {scene}`
- `borrow_rhythm {ref, fit?, at?, scene?, seed?, order?}`
- `retime {scene, duration} or {scene, snap:"song", from, to, reach?}`
- `add_sequence {properties: {id?, name}, scenes, transition?: {type, duration?, …; program: code, params?, models?}, transitions?: [one per join], background?}`

## Components

- `create_component {scene}`
- `create_component_from_layers {scene?, layers, name?, component?, instanceId?}`
- `insert_component {scene?, component, properties?}`
- `detach_component {scene?, layer}`
- `set_component_overrides {scene?, layer, overrides, replace?}`
- `reset_component_overrides {scene?, layer, componentPaths?}`

## Media, sound, captions and cues

- `replace_media {scene?, layer, mediaId}`
- `sync_clips {scene?, layer, to, search? | at?}`
- `lip_sync {scene?, layer, voice, words?, from?, to?, character?:true, mouth?: {point:[x, y] | box:[x, y, w, h], at?, shut?, open?}}` (`character:true` only for a drawn, animated or puppet character: [lip-sync](lip-sync.md))
- `duck_audio {scene?, layer, under, to?, fade?, fadeUp?, replace?}`
- `isolate_voice {scene?, layer, keep?, engine?, amount?}`
- `cut_out {scene?, layer, output?, engine?, grow?, feather?, color?, invert?, points?, exclude?, time?, keep?, drop?, above?, behind?, name?, refine?, fillHoles?, openEdges?, edge?, width?, step?, detail?, keepInside?}`
- `add_captions {scene?, text | file | words | speech | song, fix?, replace?, from?, to?, offset? | layer?, timing?, name?, start?, end?, fontSize?, fontFamily?, fontWeight?, fill?, box?, position?, appear?, look?, accent?, keywords?, hook?, reduced?}`
- `detect_beats {scene?, layer, part?: drums|bass|vocals|other, onsets?, rhythm?}`
- `set_cues {cues?, replace?, remove?}`

## Project, copies and data

- `rename_project {name}`
- `update_project {properties: {name?, videoType?, rhythm?, fps?, shutterAngle?}}`
- `set_code {name, code: "<WGSL functions>" | null}` (a piece programs share with a line `//! use <name>`: [data-lists](data-lists.md))
- `set_data {name, rows: [[1 to 4 numbers], ...] | null}` (a table programs and sounds read: [data-lists](data-lists.md))
- `waive_check {code, target | targets, reason} (target: the name or code check printed, or a scene; targets:["L3","room-*"]: several names or name patterns, of layers or scenes, with one reason; "*" is disallowed for objective sync/craft rules: off_beat, repetitive_motion, monotone_caption_layout, fake_ui_mockup, void_text_monologue, held_static, crop_no_subject, hook_readable)`
- `unwaive_check {code, target}`
- `copy_layers {fromProject?,fromScene?,layers,scene?,replaceLayers?}`
- `copy_scene {fromProject?,fromScene,scene?,replace?:false}`
- `bulk_create {scene, csv or rows, deleteMissing?:false}`

## Other

- `cut_speech {scene?, layer, words? | spans?, pauses?, restore?, ripple?, morph?}`
- `fit_music {scene?, layer, payoff?, turn?, end?, plan?, drop?, recut?}`
- `place_broll {scene?, speech, clips, lead?}`
- `color_filter {scene?, layer | layers, filter, strength?}`
- `keep_line {scene?, layer, line? | from?, to? | sound?, text?, subtitle?, look?, name?, duck?, dip?, lift?, dropout?, wait?, even?, level?}`
- `frame_shot {layer | layers}`
- `make_sound {name, code?, dur?, at?, volume?, inputs?: {key: layer | media | {layer | media, from?, to?}}, watch?: true | layer, params?: {key: number}, data?: [list] | {name: list | rows}, scene?}` (a sound you write as JavaScript: [sound-code](sound-code.md))
- `credit {layer | layers | media, credit: {title, maker, license, link} | "own"}` (who made a file already in the project: goes into the credits file, no new revision: [workspace](workspace.md))
- `place_sounds {scene?, at, under?, pump?, swell?, song?} or {from:"dna", ref?, scene?}`
- `song_move {scene?, layer?, move, at, beats?, slice?} or {moves} or {move:"auto"}`
- `match_color {scene?, layer? | layers?, to: layer | "dna" | "yt:<id>" | "file:<hash>", at?, optics?:true}` (alias `color_match`)
- `match_cut {scene?, pair:"C1", at} or {from:{clip | layer, t?}, to:{clip | layer, t?}, at?}` (a cut where one shot carries into the next: [match-cuts](match-cuts.md))
- `track {scene?, layer, at, point | box | surface: [x, y] | corners: [[x, y] x4] | camera: true, name?}` (`surface` and `corners`: flat ground, a wall, a sign, in perspective; `camera`: how the real camera moved, no `at`: [cutout](cutout.md))
- `pin {scene?, layer, to, offset?, scale?, fill?}`, and on a camera track `spot: [x, y], at?, lies?`
- `stabilize {scene?, layer, smooth?, zoom?}`
- `add_side {scene?, side: floor|ceiling|back|left|right, at?, near?, far?, width?, tall?, bottom?, x?, layer?, name?, start?, duration?, …properties}` (one side of a place a camera layer looks into; `layer` lays a text or picture there: [places](places.md))
- `stand {scene?, layer, on?, at?: [x, z], tall?, turn?, shadow?:0.45, color?, soft?:0.12, fall?: [0.4, -0.5], mirror?:0, mirrorBlur?:0}` (a figure's feet on that floor, with its shadow and reflection; `on` may be a layer whose program [draws a place](drawn-places.md))
- `pose {scene?, layer, pins?: {name: [x%, y%]}, bones?: [[from, to]], bend?: {pin: left|right|up|down}, start?, duration?:0.6, to?: {pin: [x%, y%]|{by?, turn?}|"stay"|"rest"}, easing?, loop?, poses?: [{…}], until?, moves?: [{…}], shutter?, remove?}` (a drawn figure moves its parts: [pose](pose.md))
- `shoot {shots:[{at, spot:"S3" | eye:[x, y, z], look:[x, y, z], lens?:45, roll?, shake?, to?:{spot | eye, look, lens, roll | push, orbit, rise, slide}, easing?}], until?, name?:"shot", scene?}` (one camera for each shot, cut to at `at`; the same name again films them anew. Spots come from `look {mode:"variants", cameras:true, t}`: [places](places.md))
- `bend_time {moves:[{at, speed, over?:0} | {at, to, speed?:1} | {at, catch_up:true, over}], only?: [layers], keep?: [layers], scene?, remove?}` (the scene's motion freezes, slows, runs back or shows again while its cameras and sound go on: [bent-time](bent-time.md))
- `fly_to {scene?, layer?, eye?:[x, y, z], look?:[x, y, z]|"ahead", path?:straight|track|arc, via?:[[x, y, z], ...], start?:0, duration?:1, fill?:1, whole?, easing?, camera?}` (the camera layer ends straight in front of that layer, however it is turned, or at `eye`, straight there and turning evenly unless `path` says otherwise; the receipt lists poses on its way; with `eye` a `rollDeg` animation of its own keeps running: [places](places.md))
- `focus_on {scene?, layer|at:[x, y, z], start?:0, duration?:0.5, fstop?:2, strength?:1, end?, easing?, camera?}` (the camera keeps it sharp through every move and blurs the rest)
- `depth {scene?, layer}` (how far away things are in a clip or picture: [inside-a-shot](inside-a-shot.md))
- `format {name, slots:{…}, aspect?, scene?, id?, seed?}`
- `frame {layer, rect:[x, y, w, h], at, to?, cut?, dur?}`
- `shift {at, by, scene?}`
- `mark_subject {layer, t, box, part?, shows?}`
- `match_references {scene?, layer? | layers?, remove?, lower?, made?}`
- `lift_dark {layer | layers, target?, grain?, reduced?, remove?}`
- `deblock_upscaled {layer? | layers?, ratio?, scene?, remove?}`
- `split_image {layer, boxes:[{name, rect:[x, y, w, h]}]}`
- `source {name, text}`
- `board {music, shots:[{cue, dur, pacing, media, in, crop, subject, follow, text, sound, move: {kind: drawn|type|transition|camera|ui, own:"<what happens, made of what>"} | {kind, name, ref} | {none:"cut"}, why, speed?, lift?, drop?, alts?, id?}], calls?, open?} or {snap:"beats"}` (a scene with nothing built yet takes the length of a longer board)
- `split_layer {layer, at} or {layer, from, to}`
- `trace_image {layer|media, time?, region?, colors?:4, smooth?:1, minArea?:16, background?, as?, name?} or {layer, lines:true, detail?, frameRate?, name?}`
- `use_piece {piece,scene?,at?:s,x?,y?,name?}`
- `doodle {kind: line|underline|circle|box|arrow|arc|bracket|check|cross|star|squiggle|blob, name?, x?, y?, width?, height?, color?, strokeWidth?, roughness?, passes?, seed?, scene?}`
- `hatch {name?, x?, y?, width?, height?, angle?, spacing?, cross?, color?, seed?, scene?}`
- `pen {points: [[x, y, pressure?], ...], name?, x?, y?, size?, color?, scene?}`
- `splatter {name?, x?, y?, width?, height?, drops?, spread?, color?, seed?, scene?}`
