---
name: kino
description: Makes and edits motion videos with kino, a local motion design engine (promos, ads, social clips, explainers, logo stings, animated text, captions, music cut to the beat) and renders them to MP4, GIF, PNG or Lottie. Use when asked to make, change, check or render a video, animation or motion graphic, or when kino's tools or the `kino` command are available.
---

# kino

## The short path

Every answer ends with `next:` (long ones open with it): send as is, filling `<slots>`. New video:

1. `project {action:"create", id:"orbit", name:"Orbit promo", width:1920, height:1080, duration:15}`
2. `notes` brief: `ask` (their message; `"none"` if none), `about`, then lines.
3. Save 2 references (`library {topic:"inspire"}`), study, label (`look {mode:"reference"}`).
4. 5 treatments (3+ whos), pick, signature, spine; earlier edits fail (`order_needed`).
5. `edit` with one `compose` (or `format`: `library {topic:"formats"}`), then `check {fix:"auto"}`, `look {mode:"review"}`, `render`.

```json
{"tool":"notes","action":"brief","fields":{"ask":"Plan the whole week in one view","about":{"text":"the week view","by":"you","quote":"the whole week in one view"},"message":"Plan the whole week in one view","plays_on":"web, 16:9","made_from":"kino blocks","look_sound":"dark, bold type","never":"no stock photos"},"no_playback":"just start"}
{"tool":"edit","ops":[{"op":"compose","duration":6,"beats":[{"recipe":"logo-sting","text":"Orbit","tagline":"One view"}]}],"expect":"order_needed"}
{"tool":"check","fix":"auto"}
```

## Tools

`mcp__kino__<verb>` (plugin: `mcp__plugin_kino_kino__<verb>`); CLI: `kino <verb> --help`.

| Tool | Use |
|---|---|
| `status` | The outline, `direction:`, `step:`, the plan and your inbox. Call it first. |
| `edit {ops}` | Every change: a list of `{op, …}`, saved as one revision. |
| `check` | Findings with fix ops; `{fix:"auto"}` fixes and re-checks. |
| `look` | `sheet`, `review`, `changed`, `zoom`, `try`, `source` (every clip). |
| `inspect {targets}` | Exact fields; several at once. |
| `render` | Files: `{action:"start", quality:"final", out:"<absolute folder>", wait:true}`. Final waits on defects. |
| `library` | Exact rules: `{topic:"op", name}` (fields), presets, fonts, blocks. |
| `history` | Your turns; `{action:"revert", turn:"T3"}` undoes one. |
| `notes` | `brief`, stops, plan, notes, `try` sketches, `ask` in app. |
| `project` | `create`, `open`, `import`, `share`, `record`, `manage`. |

## The loop

1. `status`; inbox notes first (`notes reply`). New chat or compaction: first say its `direction:` back in one sentence, and trust it over your memory.
2. New video: brief from the chat ([controls](references/controls.md)); from 8 s, board first.
   Save their material (op `source`); write the story.
   **A video is one scene**: `render` makes one file per scene.
3. Save 2+ edits like yours (`library {topic:"inspire", search}`), study, label their
   strips; then draft `notes {action:"set_plan", steps:[…]}`, 3-6 steps, all undone.
4. Before ticking steps done or building: save the storyboard (`edit` op `board`) and ask
   `notes {action:"checkpoint", id:"board"}`. Wait for the person's OK on the plan/board.
5. First a rough whole scene in **one** `edit` (`compose`).
   Then up to 3 sections, each an `edit` + `look {from, to}`.
6. Read the receipt, not `status`; fix its `newFindings`.
7. `check` before a render or "done".
8. One `look` per pass or section. All fixes in one `edit`, then `look {mode:"changed"}`.
9. Before a final render: `look {mode:"review"}` until every moment is reviewed; fix.
10. Ask each stop `step:` names (`notes {action:"checkpoint", id:"rough"}`): final waits.
11. Final (5 s+) needs a saved reference and a recent `look {mode:"versus"}`;
    `notes {action:"judge"}`: they pick blind. Fix where they win.
12. 15 s+, footage or speech: `notes intents`; a fresh viewer: `look {mode:"viewer"}`;
    `notes viewer`; fix bugs ([viewer](references/viewer.md)). With 13: one subagent.
13. 10 s+: one critic round: `look {mode:"critique"}`; `notes critique`; a fix list, never a gate; `notes verdict`: the bar ([critique](references/critique.md)).
14. Material short? Find footage, ask ([needs](references/needs.md)).

## Rules

- `name` on `add_layer` is its ID: later ops say `layer:"headline"`;
  `headline.in` is its entrance. Codes (`L3`, `A2`) work too.
- One scene: no `scene` field. Several: `scene:"s2"` or its name.
- Positions: top-left, scene pixels; colors hex. Text needs a fitting `width` and `height`.
- Restraint: plain cuts, 1-2 moves, one type style/grade; effects need a cue; refs are ceilings ([techniques](references/techniques.md)).
- Clip sounds (look source): keep via `keep_line {layer, sound:"door"}` or board shot `sound:{keep:"door"}`.
- `add_layer` takes animations inline: `animations:[{preset:"preset-fade", start, duration}]`; `"mode":"out"` exits.
- Sketches (`notes try`): set `move:"none"` when `ops` build your own motion (stops kino's automatic move); inspect clips with `look {mode:"try", option}`.
- A refused edit saves nothing; `next` resends it fixed, or `edit {retry:"E2", fix:{"3":{"easing":"smooth"}, "7":null}}`.
- `{status:"awaiting_approval", id:"Q1"}`: tell them; chat yes counts (`notes answer`). `{held:true}`: wait for "hold released".
- `{status:"waiting_for_you", id:"C1"}`: the person answers in kino; tell them in one line, then `notes {action:"wait", id:"C1"}`. A chat reply goes in `notes answer` (writes answer `{waiting}`).

## References

- [edits](references/edits.md): ops, refusals, fonts.
- [fields](references/fields.md): op fields.
- [building-blocks](references/building-blocks.md): compose, recipes, formats; [moves](references/moves.md).
- [captions-beats-sequences](references/captions-beats-sequences.md): cues.
- [media](references/media.md): imports, cuts, speed, B-roll; [recording](references/recording.md): sync.
- [framing](references/framing.md): crops; [screens](references/screens.md): UI; [tilt](references/tilt.md): 3D; [behaviors](references/behaviors.md).
- [storyboard](references/storyboard.md).
- [sound](references/sound.md): ducking, voiceover; [library](references/sound-library.md): SFX, music; [lines](references/lines.md).
- [color](references/color.md): grades; [cutout](references/cutout.md): cut-outs, track, pin.
- [blur](references/blur.md), [light](references/light.md), [particles](references/particles.md), [drawing](references/drawing.md); [scripts](references/script-layers.md): [3D](references/script-3d.md), [Rive](references/rive.md).
- [check-and-look](references/check-and-look.md): findings; [motion](references/motion.md).
- [ideas](references/ideas.md): story; [spine](references/spine.md): idea and lock.
- [taste](references/taste.md): readability; [lettering](references/lettering.md).
- [direction](references/direction.md): brief; [stops](references/stops.md); [dashboard](references/dashboard.md): notes.
- [render](references/render.md).
- [inspire](references/inspire.md): cuts; found [songs](references/soundtrack.md), [footage](references/footage.md), [clips](references/clips.md); [workspace](references/workspace.md).
