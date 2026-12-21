# Taste

What the checks measure, and how to keep a video small.

Contents: Taste · Basics and style · 3-Act Product Trailer Clarity & Shot Grammar Variety · Keep it small · Polish (what a viewer calls sloppy)

## Taste

- One hero per scene; it moves most. Supporting layers move less and follow it.
- Start 0.1–0.3 s after a cut. Exits take 55–75% of their entrance. No linear easing on
  position or scale, and no bounce on fades. A slow camera push may be linear and longer than
  the hero band: a custom animation (not an entrance or exit) of 2 s or more, position and
  scale only, on a layer that is not text and fills half the frame or more (a plate, the world
  group) or has role background, whose part on screen moves under 4% of the frame diagonal a
  second (e.g. 3 s from `{scaleX:1, scaleY:1}` to `{scaleX:1.12, scaleY:1.12}`; there is no
  `scale` value). Vary easing and duration by size.
- Text must be fully readable for characters ÷ 20 seconds, and should stay about 0.2 s per
  word + 2 s. Readable floor (`type_min`): body 3%, role headline 4% of the short side (32 and 43 px at 1080p); the face and size are the references' call.
- Few words in all: `word_load` counts every readable word, a clip's own UI text too (at most 2 new a
  second over 5 s, 12 at once; explainer or captions 3.5 and 24). A taste warning in a promo or ad.
  Lit windows or road marks the reader takes for letters ("Iill", "11") are not words: keep the shot.
  A line whose number ticks (a counter, a timer, "Rendering frame 8 of 432") counts once.
- Use the brand's colors and fonts only. Keep text inside the 5% safe margin (9:16: clear of
  the app's top 14% and bottom 37%).
- Set `role` on layers (headline, cta, logo, hero, decor, …) and the project's `videoType`;
  the checks use them (`library {topic:"rules", name:"quality-settings"}`).

## Basics and style

- The rules above are basics: they hold for every video, and gates never change.
- Style is a choice: hard cuts or dissolves, whole lines or word-by-word captions, kicks on the
  beat or accents between beats, a held card or a moving frame. Take it from the references the
  person chose and write it as the style spec (the techniques reference); without one, check
  follows kino's default style and says so.
- Type has no default look and no question of its own: it comes from the references you studied,
  the picked treatment's `type`, and the storyboard's style frame (the type over real footage).
  Under quick effort derive it from references and footage; Recall (`type_seen`) warns when it
  repeats a recent project's look. Checks judge readability only.
- Restraint: most shots are plain cuts on the voice or the beat. Pick one or two signature
  devices and repeat them at alike moments (a motif), not a new device per shot; spend designed
  moves on the hook, the reveal and the payoff. One type style throughout. Keep brightness
  steady across cuts (no bright shots between near-black ones).
- Vary pacing, type size and camera by section rather than adding set pieces. `busy_edit` warns
  past 3 devices, moves on over 40% of shots, over 2 text looks (a pink stream and a dim stream
  are two), or 3 bright-dark swings between shots (a dark end card aside). Fix by removing moves
  (`{op:"move", id, name, remove:true}`). `restraint` warns on a transition off a shot change,
  two grades on one layer at once, one footage moment shown twice, and letterboxed footage.
- With `fit_music` cues: `seam_lock` warns on a cut, accent or large move within 0.2 s of a song
  seam but over 1 frame off it, and on a drop or return with no change (a held shot that pans or
  punches in on it counts); only the video's scene is judged. `rest_fit` warns on a cut, accent or
  fast move inside a dropout, and on a picture that does not restart within 1 frame of the
  return. Start the shot or move at the cue's time; a hold, freeze or black suits a rest.
- Before you say done: `request_unmet` (in `check`) holds the final render while something the
  person asked for is missing (words in quotes, music, voice, captions, logo, sound effects, end
  card); notes it cannot read are listed: look at each. `look {mode:"motion", ref:"sound"}` ends
  with the cut list and the mix check (voice 6 LU over music, no clipping, no 10 LU jump at a
  clip edge, no 1 s silence, loudness range 8 LU or less for phone speakers).
- The older checks agree: `technique_repeat` lets a device repeat 2 or 3 times (a motif) and
  never counts plain cuts; `few_techniques` asks only for one signature device under 70 s (a flat
  edit); `vocabulary_budget` only holds the edit to the style bible's moves.
- Defaults nobody chose read as AI edited; each warns with its measure: `fade_only_entrances`
  (over 60% of 5+ layers coming on only fade or through a blur, blur+fade or blur-rise: cut in on a motion or the beat),
  `drift_on_every_shot` (every footage shot, 3+, drifts 0.5% to 5%: lock most off),
  `even_shot_lengths` (6+ shots spread under 0.6 stdev / mean, pro about 0.9: one long hold, a
  few quick cuts; as even as your 2+ saved references is fine, and `transitions_dense` and
  `technique_repeat`'s flash budget follow their cut and flash rate too), `split_card_layout` (big type on one half, a framed card on the other over a
  flat frame for 4 s: fill the frame with the footage, the number on it) and `page_chrome`
  (small tracked caps labels or a row of thin bars over 8 s: say it with the voice or real UI).
- Never stack a small label (a kicker or eyebrow, often caps or the accent) right above a
  headline: `stacked_label` warns and its fix deletes the label. Let the headline stand alone.
- Give each cut a reason: a beat (half-beat grid or cue, within a frame), a word edge or pause, or the
  fastest point of a move (cut on action). `cut_motivation` warns when over 40% of 8+ cuts have none.
- Vary the busyness every 2-bar phrase: a hold, a stutter, a beat of stillness, then a release.
  With a rhythm, `rhythm_arc` warns on 3 phrases in a row with about the same count of visual events.

## 3-Act Product Trailer Clarity & Shot Grammar Variety

- Ban Ken-Burns zoom-drift spam (`scale 1.0 -> 1.14` repeated across consecutive shots:
  `repetitive_motion` blocks final render) and ban the bottom-left corner subtitle treadmill
  (stamping 4+ plain titles in the same corner over a dark scrim while jumping randomly between
  screens: `monotone_caption_layout` blocks final render).
- Structure product trailers into clear 3-act clarity driven by saved `RefDna`
  (`compose {from:"dna"}`):
  - **Act 1 (Hook, 0-20%)**: Open on the product name and one crisp hook over real hero footage
    or a focused screen reveal so viewers know what the product does within 2 seconds.
  - **Act 2 (Chaptered Features, 20-75%)**: Build 3 distinct feature chapters. Open each chapter
    with a full-frame kinetic title card (varying scale, layout, or polarity), then show 1 clean
    real screen or macro crop (`screen-detail`, `cut_out`, 3D `tilt`) proving that feature.
  - **Act 3 (Beat-Locked Climax & End Card, 75-100%)**: Escalate into the drop with varied shot
    grammar (beat-snap punch-ins, optical transitions `whip-pan`/`whip-zoom`/`match-motion`,
    kinetic type hits), then resolve on a clean held end card + logo.
- Never wildcard-waive (`waive_check {target:"*"}`) `off_beat` or craft gates; fix the edit.

## Keep it small

- Every op you send costs tokens. A 15 s promo needs about 15–40 layers and 20–60
  animations, built in one or two edits.
- Never draw fake CSS/HTML window cards, skeleton placeholder bars, or traffic-light browser
  chrome from shapes or scripts (`fake_ui_mockup` blocks final render), and never fade sequential
  centered text sentences over a dark dot-grid or flat void without real footage or screenshots
  (`void_text_monologue` blocks final render). Show real product screens with `screen-detail` or
  `cut_out`, or ask via `notes {action:"needs"}`.
- Leave out fields that match the defaults (weight 400, line height 1.2, left aligned). Set
  the typeface your references chose: library {topic:"fonts", search:"condensed
  bold sans"} lists catalog fonts of that kind. library {topic:"fonts", like:"<picture>"} with
  no region measures the largest lettering box kino finds (a contact sheet works; white type
  over a busy picture too) and names it plus up to 3 other boxes to pass as region:[x,y,w,h];
  a face named in text the person turned down, or used by another project, stays listed with
  that fact in brackets. compose {footage} with saved references makes
  a brand of colors only; without any, it uses one of kino's own pairs (check warns once you
  save references, unless a style line at a saved reference's moment names the font).
- A card used several times is a component: build it once, insert copies (the building blocks
  reference has the example).

## Polish

What a viewer calls sloppy though gates pass: fix it. Each has an automatic fix
(`check {fix:"auto"}`) but render_artifact.

- Type: `font_fallback` (gate, face not loaded), `text_collision` and `text_ghost`
  (gates: texts touch or mix), `text_wrap` (a lone word or punctuation on a line),
  `type_min` (gate: body 3%, headline 4% of the short side; a URL is body), `off_brand_font`,
  `role_font_drift` (one family per role, one caption size per voice; never a font nobody chose).
- Framing: `cut_off_at_rest` (inside the 5% margin), `judder` (a big layer panning fast
  unblurred: motion blur).
- `held_static`: nothing moves for 1.5 s+. Fix: one slow move per hold. An end card still over
  4.5 s is an error. A planned still (end mark, black): `update_scene {rests:[{at, until}]}` (4 s in all).
- Warned: vocabulary_budget, brand_consistency, story_stall, hook_readable, ending_count,
  accent_budget, `text_only_open`, `pacing_jump` (cut rate 3x, unless a cue, sound or spine edge
  explains it).
- Rendered (`check` only): `text_on_busy` (words over busy detail), `small_on_empty` (a small
  picture on a flat frame), `render_artifact` (an RGB split drawing flat slabs).
- The fixes: a missing face takes the nearest loaded weight, else the brand font; the lesser
  text (a caption, else the later) moves to a free safe place; a wrap gets a width that fits or
  balances; a cut-off picture scales inside the margin; busy text moves to a calm place, else
  gets a plate; a small picture grows and crops; an RGB split softens to 40%.
