# Changelog

All notable changes to kino are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

This becomes 0.2.3.

### Added
- Found songs are ranked by whether they can be cut cleanly to a drawn video, too: the answer says where the song would start, how it is joined, and how much the picture's speed changes (#323).
- `fit_music {plan:"phrases"}` cuts a song by whole phrases for a drawn video: it starts where a phrase starts, has one join at most, and ends on the song's own last chord, which rings out. The song plays as recorded; the picture's length and speed change a little to follow it (#324).
- kino films a web page or a Mac app: the agent opens it, clicks through it and records it, and the clips land in the video. It asks before it opens a Mac app. A red frame shows when the camera runs, and the person can pause it, stop it, send it to another address or have a clip filmed again (#243).
- Notes sent while a team of agents works reach every agent right away. Pause all and Stop all act on the whole team.
- `/` in the note box lists every command, and Auto mode lets the agent ask less often. Permission questions have Allow, Always allow and Deny.
- Paste pictures and files from the clipboard with `Cmd+V`.
- VoiceOver names for every control, a visible focus line, and Mac notifications.
- Home shows the projects in one row, and moving tool cards while its prompt box is selected.
- 3D objects (`.glb`, STL, OBJ), 3D scenes with camera flights, and motion that freezes while the camera moves on.
- An agent can bring back a scene it deleted.
- Songs are split into drums, bass, voice and the rest by a real model, on the computer: turn one part up, down or off, or let moves follow one part. It is a mod of 110 MB, for Macs; other computers split roughly, and the answer says so (#277).

### Changed
- A near-black and silver look for the whole app, a timeline as wide as the window with a picture for each second, and the whole video in view also when paused.
- Six app icons to pick from in Settings.
- 3D scenes export about a third faster, and final videos are about half the size.
- What's new is a small card with pictures of the app.
- The README, the UI doc and the other docs describe kino as it is now (#268).

### Fixed
- A song whose last chord rings out was read as a fade-out, so an ending on that chord was called a bad cut (34 of 212 songs tried) (#324).
- The answer to `fit_music` shows its notes and the other plans; before, an agent never saw them (#324).
- The first beat of a bar is found by where the chord and the bass note change, not by the hardest kick. Against a reference beat tracker it agreed on 61% of 84 songs, now on 90% of songs kept out of the tuning (#324). Songs measured before are measured once more.
- A no to a song or a sound effect counts only in the video where it was said. It used to push that one, and others like it, down in every later video, and two noes closed a whole kind of music for good. A use still counts everywhere (#318).
- The app icon picked in Settings stays in the Dock when kino is closed, and Finder and Spotlight show it too (#261).
- A song ended on a hit rings out: the edit `check` gives for the ending adds an echo of that hit, where it used to fade in a quarter of a second (#305).
- Messages sent while an agent works are never lost, Stop works while Antigravity starts, and Cancel stops only its own video's export.
- Moving a shot moves its clips with it, and Redo keeps newer work.
- A picture or clip drawn larger than 4096 pixels on one side keeps its shape. It came out cropped and stretched (#303).
- A song whose bass swells before the drop has its drop marked where the beat is full, not on a soft kick a bar or two earlier. A GPU program reads 8 other layers, as its guide says; the project refused more than 4 (#306).
- Answers that led an agent nowhere: a reference save during YouTube's bot check names a local file or going on without it, a song search says which earlier songs left the full list, and `check` and `waive_check` take a rule under the name the other one uses (#306).

### Removed
- Share links that change a video. A share link is for watching or commenting; an edit link made earlier now opens as a comment link. The three routes only edit links used are gone: saving a project, applying ops and uploading media (#249).

## [0.2.2] - 2026-12-19

The native Mac app (Rust), signed and notarized for Apple silicon: `kino-0.2.2-mac-arm64.dmg`, with the zip and `kino-update.json` that in-app updates read.

### Added
- Material desk stage: while building a new video, the stage shows what the agent opens (prompt, files, song waveform, searches) and chat steps say why each call ran and which macOS-guarded folders it reached.
- Markdown formatting in chat: headings, lists, inline code, tables, code blocks, and clickable file and web links.
- Full text selection and editing across inputs: `Cmd+A`, pointer drag selection, range-based Cut/Copy/Paste/Replace, vertical arrow navigation, and Rule R8 guardrails.
- Dedicated Edit history view in the Notes drawer with a sculpted `Edits` toggle (icon and turn count), `Edit history` header, `Back to chat` button, and framed turn cards.
- UI quality gates: Rule R6 duplicate-control audit (`ControlRole`, wired into `headless_render` in Dark and Light mode), Rule R7 optical bezel gate banning cheap radar sweeps, and Rule R8 input selection gate.

### Changed
- Consolidated live agent status to a single animated 4-bar meter and phase word in the drawer header (`Thinking` / `Working`), hiding the stage caption meter whenever the drawer is open (including compact and narrow layouts).
- Sculpted the drawer header with aligned `26px` micro-pills, consistent left-edge wrapping, and subtle bottom divider.
- Replaced the flat `Max` gradient with an anodized illuminated bezel keycap using GPU inset shadows and a calm 7-second cycle.
- Timeline button stays hidden until the timeline is ready and opens automatically once ready.

### Fixed
- Persisted `compute.maxHelperAgents` (`1..=6`) across restarts, fixed `TextSwap` overlap during caption swaps, fixed `settings-perf-row` hover flicker, and removed the duplicate project switcher on Home and Videos.
- Smoothed Settings panel open/close motion, removed the old top-bar theme toggle, and wired the circular wipe animation into Settings' theme switch.
- Fixed clipped `View` and `Undo` buttons inside expanded Edit history cards.
- Preferred Developer ID signing in local macOS builds so macOS permissions stay valid across rebuilds.

## [0.2.1] - 2026-12-19

The native Mac app (Rust), signed and notarized for Apple silicon: `kino-0.2.1-mac-arm64.dmg`, with the zip and `kino-update.json` that in-app updates read.

### Added
- Direct timeline editing for layers, sound, and film shots: multi-select (`Cmd+click`, `Shift+click`, marquee drag, `Cmd+A`), delete (`Backspace`/`Delete`), drag-to-move with snapping (`Alt` disables snap), edge trimming, film shot reordering, split at playhead (`S` or `Cmd+B`), duplicate (`Cmd+D`), mute/hide (`M`), removable `Ask Agent` selection chip in Notes, quiet ruler selection bar, and right-click context menu. Every edit commits through `ProjectStore` as its own `Cmd+Z` / `Cmd+Shift+Z` undo turn.
- Live agent progress on a clean stage with unified Notes chat, clearer live work step grouping, and clean empty-video stages showing what the agent is working with.
- Built-in macOS permissions setup redesigned as tactile tiles with one-click Allow all, live toggle detection via `kino-recorder`, steady local signing, and easy access from the menu bar, command palette, and Settings.
- Drag-to-resize panels (right Notes drawer, timeline height, timeline label column, and stacked Notes height) with double-click reset and persistence in `ui-prefs.json`.
- Selectable and copyable chat text, message Reply quoting, inline chat rewind picker, and Stop and Rewind controls.
- Storyboard approval flow inside kino (`notes wait`) with short headlines, and native video-watching model support with `look video` mode.
- Local Reel Study auto-labeling and Tier-3 pre-final frame perception, plus P0-P3 agent-UX and engine improvements (valid-JSON `next` contracts, batch errors, edit receipts, spillover handling, auto A/B/C sketches, minimal board, shared 3-round auto-fix solver, Recall steering, and timing/loudness/craft guards).

### Changed
- Redesigned Settings as live tiles that open in place with real Claude, Codex, Antigravity, and Cursor logos, flat sections, and expert controls tucked under Advanced.
- Cleaned up UI copy across the drawer, stage, timeline, settings, overlays, and menus (including changing `"Let go"` to `"Clear"` on the timeline range pill and exact Mute/Hide feedback).
- Steady UI and menus across the app: fixed-width top bar controls, steady agent/format/frame-rate/palette menus, animated effort slider, growing Home prompt box, eased chips and rows, and reversed theme-toggle wipe along one circle.
- Removed the legacy JavaScript workspace, evals, and spikes so the repo, CI, docs, and third-party notices are pure Rust.

### Fixed
- Top bar groups (window buttons, the kino menu, the toolbar, Export, and the right buttons) keep their rounded boxes off the Home photo too (`components.rs` `page_shelter`).
- Fixed Antigravity connection setup, `dashboard.json` cross-process reloads with save locking, live-bridge `emit_full_sync` debug stack overflow, and `compose {footage}` card-move collisions.
- Hardened watch-video cache keys, `perf_gate` locking, `check` delta `real_edit` flags, strict bold/italic aliases, punch-in rgb-split guards, and `render` extension checks.

## [0.2.0] - 2026-12-18

The native Mac app (Rust), signed and notarized for Apple silicon: `kino-0.2.0-mac-arm64.dmg`, with the zip and `kino-update.json` that in-app updates read.

### Added
- Native imports measure a sound's beats and song shape once in the background, and the order's drafted spine puts the payoff on a measured song's drop, as the original.
- Native app screen motion: Home's videos page grows out of the videos pill and folds back into it, an opened video's editor grows out of its card (or the menu row, or Home's prompt box for a new video, whose prompt rises into the Notes panel) with the timeline and side panel sliding in after it, the stage shows the video's picture at once instead of an empty frame, grid cards arrive row by row, the video and Export menus unfold from their corner, and the toast rises into place and sinks as it fades; Reduce Motion shows each end state.
- Native app: Home's agent menu picks a model per agent app. The list comes from each installed app itself (Claude Code's own model list, Codex `model/list`, `agy models`), is kept a day per app binary, and the chosen model starts the app; a model the app stops listing falls back to Default.
- Native app: the agent menu has an Effort row (Default plus the levels the chosen model takes, as each app lists them: Claude Code's `supportedEffortLevels`, Codex's `supportedReasoningEfforts`, and Antigravity's one-model-per-level list folded into one model). The pick is `agents.efforts` and starts Claude Code with `--effort`, Codex with `-c model_reasoning_effort`, and Antigravity on the level's listed model (or its session thinking level); a level the model does not take is left to the app.
- Native storyboard ask attaches a style frame (the picked type direction over a real frame of the first footage shot), and a words-only signature's source starts from the project's own picture, as the original.
- Native `project manage` runs export queues (`resource:"exports"`: start, status, wait, cancel, resume, zip, close, one render job per scene saved into one folder), and `library {topic:"inspire", name:"forget <n>"}` takes a search off the project's numbered list, which `library {topic:"inspire"}` now shows.
- Native app: Settings, Agents, Claude Desktop has an Extension button that saves `kino.mcpb` to Downloads, so Claude Desktop adds kino's tools in one click; the extension starts the app's own `kino mcp`.
- Native try sketches are leveled by the loudness of their own stretch rather than the whole scene, look source's `heard` line names a found clip by its shot code (`F1.2`), and a `--drive` script's `keys` step sends key up too, so `keys enter` presses the focused button.
- Native app: Tab and Shift+Tab reach the Use and No sound buttons in Activity's Studying, which show a focus ring and press with Return, and `--theme light` or `--theme dark` now holds in a normal launch and in `--snapshot` runs on a data folder instead of giving way to the folder's saved theme.
- Native reference_drift also compares text alone on a plain frame, camera still and moving, cuts in motion and the longest still hold (optical flow read on the saved references and the render), and a rendered or leveled stretch that starts late plays the scene's sound from its own start.
- Native reference_drift compares big type and word-by-word text entrances with the saved references, look versus reads the kept check without building fonts or gathering facts, and a quieter try sketch gets the loudest one's level by its sound alone, its video copied.
- Native look versus says the reference_drift, reference_range and skeleton gap lines above its rows, look source of every clip names the shortest lines its videos say, and a try round without a measured reference levels its sketches to the loudest one.
- What's new: after an update, Home shows a small card in its bottom right corner with the newest day's big changes (up to three), one at a time, each with a picture taken from the app (a small "What's new" button in a small window). Settings > Updates has every day with its pictures, and a button for the rest of its lines. The news and the way to take a picture (`scripts/whats-new-pictures.py`) are in `crates/kino-ui/whats-new.md`; a test fails when a big change has no picture.
- Native try rounds record the loudness they asked of their clips, look source of one clip says what it heard (level, voice and lines, muted here), and look versus reads the whole video across its scenes.
- Native shape answer reshapes the scene itself (update_scene plus frame_shot in one edit, a saved board's crops re-framed and an approval kept), the dropped treatment becomes pick D from the origin search's word with the origin line above the picks, and publish offers a footage replacement call for a long official clip.
- Native brief save runs the origin search (YouTube titles for the person's ask, kept for the board ask's ask line), and the answer to the board's shape question is saved as the brief's plays_on line in the person's words.
- Native full check keeps the crop line (narrow shots with no face or subject found, and how each was marked) and the ask line (which shot shows what the person asked for) for its revision, the board ask prints both after the shape line, and look `source` on a layer writes the look down.
- Native publish answer offers a library song swap near a found song's tempo (an import by `music:<id>` and the src update), the board ask says the shape kino guessed against the footage's majority shape, and the shown words of a staggered text change count lines and words with the loaded fonts.
- Native board ask names the clips' lines when none is heard and lists the treatments to pick (with the dropped one as D when only it has a word of the person's message, which a pick can then take), and the board stop refuses with `move_needed` and the moves that fit while the hook, reveal and payoff all lack a designed move.
- Native copies made with `count` or `at` can be named by later ops of the same edit; the storyboard look says whether sound search is on; the board ask adds the waived and guessed-bans lines; a final render's refusal and receipt say what is waived, and its check gate sends a blocking error's own fix as an edit.
- Native check's `mix:` line and a try round's clips follow the saved references' loudness as a render does, and the app's Activity shows this turn's found sound effects with Use and No buttons that keep the person's sound taste.
- Native cut_out holds the nearest found shape over a lost subject gap of any length; a native footage scan reads figures (bodies) so figure filters work; a native render's "auto" loudness follows the saved references' measured loudness.
- Native cut_out cleans a subject clip's edge against the background plate and fills it with the subject's color, and a cut-out still being made no longer refuses the whole edit: the other ops are saved and the receipt's `deferred` names what to send again; a native footage scan saves a sheet of its 12 best stills, which `look {mode:"source", ref:"F1"}` shows.
- Native isolate_voice keeps its stems (at most 100 folders and 2 GB, least recently used deleted first) so a repeat answers at once; native cut_out picks the engine for `behind` from the clip's people scan, replaces another engine's cut-out in place, and answers after 50 s that a long cut-out is still being made.
- Native cut_out gives the copy `subjectShapes` (how much of the frame the subject covers and how straight its outline is, over time) and says where Play shows frames without the subject and where a move on it fits; a native render fits its loudness gain with trials as the original does, and check's mix and cue lines say when "auto" was fitted.
- Native look versus pairs its rows by kind of shot (opening, loudest change, ending, board pins first), says which board shots and pins it left out, adds hero fill and contrast gaps on matched rows and the softness and accent lines.
- Native check warns `missing_glyphs` for text that draws as boxes, names the fonts that have those characters and fixes it with `fix:"auto"`; `library {topic:"fonts", search:"∞"}` names fonts with one character; `library {topic:"media"}` finds the shots of a video imported before kino found them.
- Native `library {topic:"media"}` finds files by part of their name, 30 a page, with a video's shots; a scan of a video without captions offers a line the project's references say as a ready `said:` call; look versus says what is on the reference's screen at each labeled row; measured mixes are kept on disk (128 files, 32 MiB, least recently used deleted first) so a restarted app does not hear them again.
- In the native app, set_font of a face that lacks a character of the text (such as "∞") sets the face anyway and draws only that character in a font whose glyphs have it, as the original does; with no such font it is refused with the fonts kino looked at.
- The native footage finder listens to a found video with no captions when `said` asks for words (whisper on this computer, kept per video), hears imported clips the captions miss, matches said words with accents folded, and fetches the multilingual whisper model once when a clip speaks another language.
- The native app finds installed fonts that look like the lettering in a picture (`library {topic:"fonts", like}`), its role_font_drift size check follows the original (body text, guessed bible sizes as information, its wording), and board page 1 says what the scanned footage holds for a face and the place.
- The native footage finder narrows a scan with `filter` and `sort`, filters every saved scan with `scan:"all"`, says how many shots the video's song needs and lists that many picks, and answers a repeated search from the day's kept results without asking YouTube again.
- Native check and the final render name where the style bible's fonts differ from the screen, with the notes brief call that updates the bible and the set_font edit that sets the layers back; role_font_drift holds a role to the bible's face with a set_font fix, a fix:"auto" answer's data carries `applied`, and a bare background line names a video or image shot's brightness from one small frame, as the original.
- The native footage finder reads a found video's captions as the original: scanned shots say their lines, `said` finds the line that says the asked words and makes its stretch the next import, imported clips say what they say, and a logo burned into the video is found across the scan, said once and given its crop on import.
- Native `project {action:"import", file:"F1", options:{shots}}` imports scanned shots of a found video as the original: the joined stretches download at 1080p at most, each shot is cut exactly to H.264 and keeps its credit and F code, clips already cut are reused, and the scan's next names this import again.
- Native check prints the original's scene cue lines (what plays on the song's drop and section starts and the spine's payoff, whether it was shown before, and where a board-built scene disagrees with its saved board) from a kept song shape, a check with pixels adds how alike the first and last picture are to the `returns:` line, and a brief read deals the deck as the original.
- The native footage finder searches YouTube (`library {topic:"footage", search, source:"youtube"}`) with the original's filters, ranking and F codes, scans a found video's best stretches at 360p in the background and saves the ranked shots as the original's scans, which the cue rows and the variety line read; `note`, `want` and the list follow. Importing a scanned shot is not native yet.
- Native keep_line caps a lifted line's peak under the -1 dBFS limiter ceiling and says so on its receipt, an edit that moves a shot prints the `variety:` line when the edit is narrow, the final render refuses references saved after the first build of a briefed video (with a ready waiver call), and check makes a picked deck variant's deal the project's deck, as the original.
- Native edits that set or change a text face say whether it is loaded (`font: ... loaded from kino's font catalog`, or `not loaded: drawn in ... now` with the call that loads it) and set a face kino can fetch at once, as the original; native `look {mode:"review"}` rows carry the person's viewing log and the answer ends with the returns, bare-background and made lines.
- Native check prints the original's `variety:` line after the made line (sources, reshown file time, move stacks, card styles, and an offer when narrow), and the look board's cue rows and that offer name the unused shots of the project's kept footage finder scans, kept as the original (300 files, 200 MB, least recently used first).
- Native check prints the original's `made:` line after the returns and bare lines: how much of the video scene (or the scene asked) kino made by time and frame area, by kind, with captions apart, the deck's unused cards and the saved references' own made share.
- The native app ranks found sound effects by how they sound against the words with CLAP when it is installed (`library {topic:"inspire", name:"sounds <n>"}`), and the person's `use` and `no` on a sound are kept as their sound taste, reach the agent and rank later searches, as the original.
- Native check names where the scene background shows between full-frame shots (`bare background @t:`, with the call that closes the gap) and full-frame pictures that leave an edge uncovered (`bare strip:`), as the original; its `mix:` line and place_sounds now name the limiter ceiling the native render really uses, -1 dBFS.
- The native app finds sound effects on YouTube (`library {topic:"inspire", search, kind:"sounds"}`), measures each in the background and imports one with its credit (`project import source:"yt:<id>"`), and checks a piece's media files (type, size, first bytes, fonts and LUTs) before importing it, as the original.
- Native check reads the song beside its `mix:` line as the original: the mix over the second before and after each drop and section cue (read as a default render plays it), how the song ends with the hits near the end and the one edit that ends on a hit, how long the song is out or under half its volume, and the `mix:` line's under-half-volume clause with its keep_line call.
- The native app fetches a Noto fallback face for characters no font here draws when an edit sets a text layer's text or font (only the subsets those characters use, kept and never fetched again), and renders draw it, as the original.
- The native app's `add_captions {replace}` on a found song looks its synced lyrics up on LRCLIB as the original (only artist, title and length sent, kept beside the file and never asked twice, a miss remembered a week, nothing asked offline).
- Native place_sounds makes room under the master limiter as the original (the sounds under a new effect dip, the effect comes down for the rest, and the receipt says so in its `peak:` clause), and native check names where the mix passes the limiter on its `mix:` line; `check {fix:"auto"}` turns those places down and measures the mix before and after.
- The native app fetches open-license foundry catalog fonts for set_font and the caption face (checked, kept and never fetched again), and keep_line `{sound}` hears a clip's sounds with Apple's sound classifier, as the original.
- The native app's set_font also fetches Fontsource (Google) families, one file per Unicode subset the text uses, kept and never fetched again; with no weight given it sets the fetched nearest weight, and it refuses unknown names and class words with the original's words.
- The native app's library sounds work from the app bundle (every catalog ships in it), library tracks are measured for their beat on import, a person's own short sounds are heard at edit time, and Openverse (and Freesound with a key) sound search and import work behind the Settings switch.
- Native captions as the original: add_captions `{speech}` takes the brief's caption face when this Mac has it, a final render's notes name a caption that gives the ending away early (waiver `spoiler`), and look lines hears a clip in its own language with the multilingual whisper model.
- The native app brings built-in library sounds in itself: place_sounds (`at:"all"`, `what`, `kind`, `sfx:<id>`) and `project import file:"sfx:<id>"` download a pack once, take the sound out of it (or make a footstep or cloth), import it with its credit and reuse it; the app bundle now carries the sound library's catalog.
- Native check answers name the deck's unused cards with a ready call for the first, offer faces that fit the brief for a default sans, and say why each auto fix was not applied, as the original; a deck with a set piece no longer stops deck_unused from running.
- The native server takes .glb models and .riv files uploaded with no type, by their name's ending, and checks them as an import does; importing a piece checks its .glb and .riv files the same way.
- Native `place_sounds` takes the agent's form as the original: `at` with action ids, seconds, `{at, sound, what, kind, under}` or `"all"` becomes sounds with their peaks, a loudness curve measured with 0.4 s of silence after each effect, their catalog level, the louder pool of their kind, their heard record and asked themes, plus the scene's beds and levels; `"all"` runs the synced pass with each sound as bright as the song at its hit, never twice in a row. Refusals and the not-found answer use the original's words.
- Native check answers carry more of the original's lines: what a final render also needs on the counts line, waiver notes and stale waivers, the techniques used, which devices return and when, an early `next:`, and one line for the same check repeated at the same revision.
- Native references close their gaps with the original: `reference_drift` runs against the saved references, a full check reads the text of references saved before text was kept and downloads a YouTube reference again when its kept copy is gone, and reading a YouTube reference prints its public Most Replayed humps beside what kino measured.
- Native references keep the text Apple Vision reads, as the original: measuring a reference reads its text 4 times a second (first 90 s) and keeps the shares, reveal counts and limits on its record, so `reference_range`'s text row runs for native-measured references.
- Native references are heard as the original: a full check that listens measures each saved reference's sound once in the background (voice spans, first lines, loudest change, LUFS), counted as pending until kept, so `reference_range`'s voice row runs; the scan keeps each reference's dark share for its dark row, and YouTube downloads pause 15 minutes after a bot check unless `measure` asks.
- Native `notes checkpoint {id:"board"}` asks the storyboard stop as the original: the board's shots in its wording, its refusals, and after a redo which named shots changed, changed without being asked or were missed; status shows the `to final:` line once the video is built and checked, and a final render's refusal lists every gate left with its call (`A final render still needs: ...`).
- Native final renders wait for every open stop as the original: board, rough, color and sound, each from its skip length, unless the settings, the brief's controls or "stop asking" let it go; a stop answer that passed on a built video ends with the `to final:` line naming every gate left.
- Native board redos name their shots and the app's stop answers settle first, as the original: a board redo or approve with notes says which shots the reply named (`fix only what they named (shots 2 and 3)`), an answer in the app refuses a round that no longer waits in the original's words and tells the agent in its inbox, and a final render waits while the board stop is unasked, waiting, a redo or a lapsed approval (`stops_open`).
- Native `reference_range` reaches the app as the original: check hands it each measured saved reference's look and heard voice and the whole lines the video's clips say, and its text and voice rows run when no frame renders; `held_static`'s push retargets an existing scale animation, later animations start from the changed values, and nested layers move by their world delta. A 60-layer data check median 6.01 ms before, 5.89 ms after (release build).
- Native stops settle and board answers freeze as the original: a board approval keeps the board it showed, a later board change answers `board` with what lapsed or was revised (and whether the approval stands again), a waiting stop closes when the work moved on, the video is under the skip length, or the settings or the brief's controls say go; the deck's set piece follows the moves the brief's ask names.
- Native `voice_under_bed` hears as the original: spoken lines from the heard words, the leveled voice against the beds as heard, and every 2 words in a row 3 LU over them, in the original's words and numbers; `reference_range` has the original's voice row (a voice before the loudest change of the music) and its pending note, ready for the saved references' heard voices.
- Native decks deal seen cards as the original: what saved references were labeled with (`seen`) weighs the matching cards (at most 3, 2 per reference, never over half the hand), a clip with a face counts as a subject, kept spoken lines count, and keep_line's call names the first line a clip plays; `look {mode:"reference", seen}` labels the shown moment in the same call.
- Native `held_static` offers the original's fixes with its wording: a slow push, letter spread or drift for each hold and a slow push on the whole end card (applied by `check {fix:"auto"}`), a cut for a dead silent end, and the creeping-end error; the sound rules' entries carry each file's kept LUFS curve (a full check measures a missing one, once a file) and a song's loudest played change, and status, look and review read them too. A 60-layer data check takes 34 ms against 29 ms before (debug build).
- Native `status` shows the creative deck as the original does (the hand, a note when the material or spec changed, why cards were dealt), dealing it when due in the call's one bookkeeping write; made-card calls name the project's own clip and song; `library {topic:"inspire", name:"copy <project>"}` copies another project's saved references and their takes.
- Native check sees script layer motion and hears speech as the original: where nothing else moves, each shown script layer is drawn every 0.45 s at 320 px through the shared script host and frame cache (5 s limit; an unfinished answer is not kept), a changed picture counts as motion for `held_static`, and held frames are named with the original's wording (each hold, and the layer that just sits there); the sound rules get each heard layer's kept transcript and its loudness from the kept `.peaks` (never transcribing), so music_hard_stop and end_on_fade read real levels. A first check of a 4 s script scene drew its frames in 0.23 s; again 1 ms (debug build).
- Native `project import` takes .glb models and .riv files with the original's checks and refusals: a model's record counts its meshes, nodes, materials, images and animations, and a .riv answers with the ready Rive player edit sized to the first scene, so model and Rive inputs draw in look frames and renders.
- Native sound files imported before peaks were kept get their `.peaks` on demand, as the original: `manage media peaks` keeps them from the decode it already does, a full check and place_sounds make them for the sounds they read, and the app's timeline asks for the shown sound clips in the background (one file at a time, nearest the playhead first, only while the window is in front with the timeline open) and draws their real loudness instead of placeholder bars.
- Native YouTube references are downloaded and studied as the original does: saving `yt:<id>` downloads a 360p copy (never over 1080p) of its first 90 s once with yt-dlp (no config, cookies or cache; one job at a time, low priority, 180 s limit), keeps it in a 512 MiB clip cache (oldest deleted first) and makes its strips, cuts and length, so `measure` and `borrow_rhythm` work on it; without yt-dlp the save and `measure` give the install hint.
- Native script layers draw: look, check, the app's stage and native renders run Canvas2D and three.js scripts in one shared `kino-script-host` (offscreen, one picture per time, frames kept up to 96 MB, closed after a quiet minute), where before they answered "this kino cannot run scripts yet". A 2 s 1080p draft with a 1000 by 800 px 3D layer renders in 0.93 s against 0.53 s without it (debug build). The app bundle now carries `script-libraries`.
- Native `look {mode:"sound"}` and `look {mode:"motion", ref:"sound"}` draw the scene's sound map (mix, music and the rest measured in process, lines over music, beats, song sections, dips, cuts, mix check), and `look {mode:"motion", ref:"lines"}` hears each kept line in the mix with whisper; before, `motion` ignored `ref`.
- Native `check` answers in the original's words (the `rev · err · warn` header, one line a finding with its ref, time, fix and auto-fix ops, ten findings at most, the advice and auto-fix summary, the Rules line on the first check), checks every scene and runs pixel checks unless `pixels:false` (about 0.45 s on a short project, 0 s for the same revision again), and the final render gate reuses that full check; `listen` is true or false.
- Native `inspect {targets:["cuts"]}` (and `cuts[from=N]`) lists every cut of the video with the clips on each side, the kept words around it (MID-SENTENCE when a sentence is cut) and the loudness change, as the original does; before, it was refused. Named layers past the first 10 now stop at the original's 12,000 characters, with the call that reads the rest.
- The Mac app's timeline shows a Voice lane of spoken sentences, caption blocks, separate Music and Sound rows, and a pinned lane per agent with the parts it holds; empty lanes are hidden and a click on a block moves the playhead.
- The native app keeps waveform peaks beside each imported clip or sound (`<file>.peaks`, the original's format and resolution, decoded from the sound only at low priority, once per file), so `inspect cuts` gives each cut's dB change on native imports instead of `dB unknown`; importing a 1.5 s clip takes about 30 ms longer.
- Native `library {topic:"inspire"}` answers `seen` (labels a saved reference's moment after a look showed it, stored as the original stores it, read by check's type rules, `look reference` and the order's label step), `measure` (scans a video on this Mac again), `cancel`, and refuses `forget`, `use` and `no` with the reason; before, these names fell through to a reference lookup.
- Native `notes {action:"deck"}` deals, rerolls and swaps the project's hand of techniques and set piece as the original does (stored where check and `variants {vary:"deck"}` read it), and `notes {action:"publish", where}` answers the 9 platforms' facts, the video's found sources and a trim call for a long official clip; before, both answered `unavailable`.
- Native `check` flags a text in one of kino's own fonts (the treatment and kind pairs, the looks' fonts, Noto Serif) once the project has a measured saved reference, unless a style line at a saved reference's moment, the person's own style fonts or their words (not after a "no") chose it, with the original's message and fix; before, `default_font` read only the common default fonts and matched names inside other words.
- Native `notes {action:"answer"}` records the person's chat reply to a stop, an approval or the treatment pick as the original does, so the edit it held goes on; `withdraw`, `plan_done {step}` and `release` work too, and `judge {videos}`, `publish`, `deck` and `helper` say why this app cannot do them yet.
- Mac app: a panic on any thread leaves a crash log in the data folder's `logs` (newest 10 kept), and the next launch offers Show log; Settings, Agents adds Cursor and VS Code install links and a Claude Desktop config block to copy.
- Native renders draw `motionBlur` (or `options.shutterAngle`, `options.motionSamples`) and `dither` as the original does: a final blurs half a frame and dithers, a draft neither, the scene's shutter replaces the default, and only frames that move are drawn more than once; before, native renders ignored both. The loudness check's warning says why the gain held.
- Native `inspect` reads every target form the original reads: `speech:<layer>` transcripts, filtered `cues[kind=..,from=..,to=..]`, selectors, globs, and the `target`, `layers` and `speech` names; before, it read only names and a bare `cues`.
- Native `frame_shot {layer | layers}` frames a hand-placed video as the original does: it reads the file's size and burned-in marks from its media record and the faces from its saved people scan, crops on the marked subject, the face or the saliency box (or makes a card over a blurred copy), and says in the receipt when a mark still shows (with the shift and soft-cover edits), when no faces were measured and when animations still move the old box.
- Native `compose {footage}` frames shots on subjects marked on the clip's layers and on a saved people scan (where the eye goes), as the original does; a tall-frame footage edit with a card over its blurred copy now builds (its group's name is its ID).
- Native `look board` page 1 says the board's pace beside the references, the song's beats after its drop, what plays on the song's and story's cues and the Move Bank's picks for them; its row lines wrap and say how many more lines the text has. Song sections follow how the song plays (`song_sections_played`).
- Native `notes brief` saves lines under `brief.fields` with a revision, their message (`fields.ask`), length, style, replies and `no_playback` as the original does, with its refusals (a quote they did not say, every problem at once) and its receipt (`brief rN saved: ...`, `missing:`, `step:`); before, each key landed at the top of the brief and the revision never rose, so the order missed what the agent saved.
- Native status shows the original's `direction:` and `step:` lines and `next:` call: the brief's questions and playback come before the order, then the board stop and the build, or the latest stop round.
- Native order compares before the first save (a second search or 3 of one search's results read, as the original keeps `refSearches` and `read`), puts the person's song in the first search with an `alt` search without it, checks and stores `notes brief {style}` and `{controls}` as the original does (every problem at once; controls as `{stops, skipUnder, quote}` so `board:"go"` reaches the board gate), and status names the direction lock past 30 layers and the material check (`notes needs`) of a video with footage.
- Native `look {mode:"board", page?}` draws the saved storyboard (4 shots a page with crops, subjects, stills and measured flags, the text within 200 tokens a page) instead of even frames of the scene, and refuses with no storyboard, as the original does.
- Native order and board gates: a briefed video's first build waits for 2 studied references (`order_needed`) and its first build, first cut and drafts for the storyboard (`board_needed`), as the original does; status names the next order step.
- Native treatments: `notes brief {treatments}` saves 5 treatments and a pick as the original does, and the order asks for them, their pick and the signature and spine the pick drafts before the first build; a full check by the agent records its revision.
- Native footage plan (`kino_blocks::footage_plan`): the whole `compose {footage}` plan (moments, song seams, pace, burst, impact cuts, layouts, transitions, captions, deck cards, words) and the reference pace, matching the original plan for plan; `compose {footage}` does not use it yet.
- Native `look {mode:"motion"}` reads the model (trace text and four-lane graph, no render), and a review moment's key holds missing fonts and the words a changing text shows then, as the original does.
- Native `look {mode:"review"}` shows the key moments (riskiest full size), saves which it showed and repeats only what changed; a final render lists unreviewed moments in its Open notes, as the original does.
- Native footage plan (`kino_blocks::footage_plan`): the whole `compose {footage}` plan (moments, song seams, pace, burst, impact cuts, layouts, transitions, captions, deck cards, words) and the reference pace, matching the original plan for plan.
- Native `compose {footage}`: measures the clips, music and voice, plans the edit, writes its ops, brand kit, end card room and cues into a new or rebuilt scene, then runs match_references, as the original does.
- Native `compose {footage}` finishes the edit before saving (match_references unless `match:false`, then check's safe fixes in up to three rounds) and reports `finished`; a dry run lists the whole plan in words. `check {fix:"auto"}` now builds one scene view per version instead of one per finding.
- Native notes needs finishes a need (status made with layers, sent with media or layers), and a final render waits on needs_open and needs_unchecked, as the original does.
- Native look board's heroes line names the song's sections and drop from its saved music map, as the original does.
- Native `cut_out` draws the subject's outline as a morphing path (`output:"outline"`), gives a copy its own span (`at`, `dur`, `until`), and the critic packet ends with the motion trace, as the original does.
- Native `variants {vary:"deck"}` remakes a composed scene with the project's next decks (transition, entrances, camera and texture cards), as the original does.
- Native `cut_out` holds the nearest found shape over short gaps where Vision loses the subject and keeps only the objects under `points` (with `exclude` and `time`), followed through the clip, `engine:"color"` clears an image's flat background (`keepInside`), and `edge:"auto"` is crisp on drawn footage, as the original does.
- Native agents borrow a saved reference's rhythm (`borrow_rhythm`) as cue marks, and `board {snap:"beats"}` takes its beats per shot from the project's references, as the original does.
- Native agents measure footage (motion, faces, events, loudness) and look at a project's hero moments with `look heroes`, then pick 3, as the original does.
- Native `match_references` grades shots toward the brightness of the saved references, look board and look source name the hero shots, and heroes refuse clips over 1080p instead of decoding 4K, as the original does.
- Native agents render each try round option into a short clip and look at it with `look try`, as the original does.
- The native app shows each connected agent (its app, what it is doing, its last calls), what the agent studies (found and saved references), and logs played, skipped and replayed stretches to the viewing log, as the original does.
- Native agents save reference edits to a project with their frame strips, look at them with `look reference` and `look versus`, and a final render needs a saved reference, as the original does.
- Native moves that take a subject make their own cut-out (or go on without one where none can be made), as the original does.
- Native `board {snap:"beats"}` moves the storyboard's cuts after the song's drop onto its measured beats, as the original does.
- The native app pins a frame note to a clicked spot of the picture (the agent gets `area` and `point`), shows open pinned notes on the frame, and saves good and bad marks to the viewing log instead of as text notes.
- Native `trace_image {layer, lines:true}` draws a clip's subject as animated line art traced from the footage, in the preview and the export, as the original does.
- In the native app, an agent's final render names the open viewer and critic passes on its receipt, an agent edit that deletes a layer an always note keeps (`notes keep`) is stopped for the person, and `look` try, heroes, reference and versus say what each still lacks.
- The native app reviews any turn with `[` and `]` and reverts it, marks the layers the agent changed until you look, shows the frames the agent looked at, draws real layer bounds, and follows the agent's newest save.
- The native app opens a finished render when asked (Open when done) and leaves a card to open it or show it in Finder; answers the Mac's media keys and shows Now Playing; groups videos by folder (agents file them with `project create {folder}`); and points notes at a time range dragged on the timeline.
- Native agents cut subjects out of pictures and footage (`cut_out` subject, silhouette and matte, with above and behind), as the original does.
- In the native app, agents transcribe speech (whisper-cli, kept beside the file) for `cut_speech`, `add_captions {speech}`, `keep_line`, `place_broll` and the viewer's heard.txt; `duck_audio` and `sync_clips` measure loudness and sound match; and board shots with sound {keep} keep their clip's sound, as the original does.
- Native compose from the board lifts dark shots marked lift, as the original does.
- The native app tracks each frame note (queued, working, fixed, done) with Looks good, Not yet and Always; holds with a note ("hold keep the logo"); answers stopped edits and material needs; and lists stops waiting in other projects.
- The native app steps through scenes with `{` and `}`, draws a full quality frame with `o`, zooms the stage with `+` and `_`, filters the Activity log with `/`, and closes its window with Cmd+W (the Dock icon opens it again). Timeline zoom moved to `<` and `>`.
- Settings > Agents connects Claude Code, Codex and Antigravity to kino and shows which are up to date. After an app update, kino replaces each agent's older copy of its instructions by itself; a copy you changed waits for your click and is backed up first.
- Settings > Agents installs the `kino` command for Terminal as a link to the app, so it is always the app's own version.
- `move` in the native app runs all 63 moves the JavaScript engine has, from your layers, pictures, brand and fonts (before, a move made simplified layers). The same id makes a move again with your changes; `remove:true` takes it away; a move at a cue lands on it; its cues are written and taken away with it.
- `library {topic:"moves"}` in the native app lists every move's fields, and with a name gives one move's fields and an example.
- `render` in the native app writes caption files (`.srt`, `.vtt`) beside a video by default (`captions:false` leaves them out), a `.credits.json` of the found files it plays beside each picture or video file, and a `.credits.txt` to paste beside a final video.
- In the native app, agents can save a text layer's animation as an effect (`effects save {name, sourceAnimation}`).
- In the native app, the `splatter` shorthand draws paint splats and ink splashes.
- In the native app, `outlineGlow` gives text the hollow glowing look.
- The native app shows macOS notifications when an agent needs you or a render fails.
- In the native app, `lift_dark` brightens a dark shot with a curve read from its rendered frames, and `deblock_upscaled` smooths the codec blocks of a blown-up clip, as the original does; `match_references` is refused (no measured references yet) except `remove:true`.
- In the native app, `detect_beats` and `fit_music` measure the song's beats and shape themselves and keep them beside the file, as the original does (before, both were refused for a missing field).
- In the native app, `retime {snap:"song"}` moves cuts onto the song's saved onsets and beats and the storyboard follows, as the original does; `board {snap:"beats"}` and `borrow_rhythm` are refused for now.
- In the native app, `match_color` grades footage toward a reference shot and `isolate_voice` splits a layer's voice from its background, as the original does (DPDFNet only when its model is installed).
- In the native app, `mark_subject` keeps the agent's subject boxes on video layers.
- In the native app, `frame` moves a 2D camera so a region of a layer fills the frame.
- In the native app, agents write the storyboard (`board`) and build it (`compose {from:"board"}`), as the original does.
- In the native app, agents track an object in footage (`track`), pin a layer to it (`pin`) and steady a shaky clip (`stabilize`) on macOS, as the original does; `cut_out` is still refused.
- In the native app, agents save brand kits and source material and split a screenshot into pieces they can animate.
- In the native app, `trace_image` turns a picture or video frame into editable flat-color vector paths.
- In the native app, agents set and remove named cues (`set_cue`, `remove_cue`), change a scene's length (`retime`), insert or take out time (`shift`) and make new scenes from template scenes (`make_template`, `use_template`).
- In the native app, `manage` has starter templates, JSON document import and export, Bulk Create CSV templates and previews, and media originals and peaks.
- In the native app, agents duplicate layers (one copy or many in a line, grid or ring), split clips, move, scale and turn several layers at once, and import SVG as layers.
- In the native app, `duplicate_layers {at, vary, withMoves}` places copies at chosen times or cues and steps a field over them, as the original does.
- In the native app, agents align, distribute, stack and fit layers (`align`, `distribute`, `stack`, `fit`), as the original does.
- In the native app, `look {mode:"viewer"}` and `look {mode:"critique"}` make the packets a fresh viewer and a fresh critic read, and `notes` records their answers (`intents`, `viewer`, `critique`, `verdict`), as the original does.
- In the native app, agents copy layers, scenes and animations from other projects, apply saved easings and text effects, and save, share and reuse pieces (`use_piece`, `manage pieces`).
- The native app's Help menu has Licenses, which shows the third-party notices in Finder.
- The native app's Edit menu has Cut, Copy and Paste, and Cmd+X and Cmd+C work in its text fields.
- Native renders level their sound to a loudness target (auto by default, or web, podcast, broadcast, off or a LUFS number), and the file check warns when the result misses it.
- The native app draws shape modifiers (round corners, bloat, twist, zig zag, roughen, offset) in its preview and renders; it ignored them before.
- The native app checks every finished render file (size, codec, frames, duration, sound levels) and compares a final video with its frames, as the original does.
- The native app's reference preview shows the file's real waveform, tempo and beats instead of made-up ones.
- In the native app, deleting a project forever also deletes the media files only it used and revokes its share links, as the original does.
- In the native app, an agent's long final render, render over an existing file, large import and scene delete wait for the person, as the original does.
- The native app records the screen for agents (`project record`), and its top bar's REC button stops a recording for real.
- The native app's `project share` makes a view, comment or edit link once the person allows it; the app keeps the link.
- In the native app, an agent's archive, delete forever and folder delete wait for the person to allow them, and allowing runs the call.
- The native app's `project {action:"manage"}` works: folders, the project list, Trash, comments, saved easings and text effects, and media credits.
- Importing a kino render into the native app keeps the credits of what it plays (its `.credits.json`), and a render of a video that plays it lists them again.
- A final render in the native app waits while a check error, or in a real edit a warning that is not taste, is open, and names each (a draft is allowed).
- A final render in the native app says the `publish:` line (what it plays, the credits file to paste, what each platform usually does), and its gate counts warnings only in a real edit (a brief and enough layers) and judges at the render's own frame rate, as the original.
- The native app updates itself: it finds a new release, downloads and verifies it after a click, and installs it on Restart to update (Settings, Updates, and kino, Check for Updates).
- `scripts/release-macos-app.sh` builds the signed and notarized release files.
- The native app and the `kino` command draw text, pictures, clips, GIFs and LUTs, and import media, fonts and LUT files. The app plays the video on its stage, with its sound.
- Add footage, and files dropped on a video, join the video's media; files given to a new video do too.
- Exports carry the full sound mix: volume moves, fades, filters and speed changes.
- `look` in the native app sends agents the picture itself, not only the path of a file.
- `look` in the native app has `frames`, `changed`, `variants` and `source`, and follows its fields: `layer`, `anim`, `rev`, `times`, `every`, `grid`, `width` and `page`.
- `edit` in the native app refuses fields an op does not have and names them, honors `retry` with `fix` (also from the `kino` command), and has `set_font`, `variants` and `pick_variant`.
- `compose`, `recipe`, `transition`, `format`, `variants` and `apply_look` in the native app build the scenes the JavaScript engine builds: your text, pictures, brand and fonts in all 24 recipes, 3 transitions and 5 whole-video formats (before, a recipe drew placeholder text). A recipe on an empty scene brings a background its text can be read on.
- `library` in the native app lists each recipe's fields with their limits, each video format's slots with an example, and the fields of the ops that build scenes.
- `check` in the native app knows media sizes, the brief's length, style and requests, and the house memory; `fix: "auto"` applies its fixes.
- Redo (Cmd Shift Z, and Edit, Redo) in the native app, and the standard Mac menus: About, Hide, Window, Help and Full Screen.

### Fixed
- Home's Start button is the word alone, with no arrow inside it. Once there is a prompt, a band of light crosses it and a glow blooms; while the pointer is over it a light circles its edge; a press sends out a ring. It asks for frames only then, and holds still under Reduce Motion.
- The Videos page showed plain colored blocks for videos made of pictures. Each video's picture is now made again from its real frames.
- The packaged app includes the kino skill, so `kino setup` works outside the project folder.
- Settings' copied MCP configuration names the app's real path, not a `kino` command that may not exist.
- The Project tab's check findings read as rows (rule and time on one line, what it found below in quieter ink, a hairline between), Ask to fix is a bordered button that eases in only under the pointer or with Tab, and a finding repeated in each format scene shows once.
- `check` no longer calls words `lopsided` that rest on the center line and then drift off it slowly.
- The share link the native app copies now opens the shared video.
- Named animations and effects play as themselves in the native app; they were all plain fades.
- An export that needs something kino cannot draw or hear stops and names the layer.

### Removed
- `place_move` and `remove_move` in the native app: `move` with an id makes a move again, and `move {remove:true}` takes it away.

### Changed
- Three icons now show what their buttons do: Follow edits is an eye, Lock is a padlock that closes when locked, and Redo beat is a circular arrow.
- Home's Start button is a small "Start" button with an arrow at the end of the prompt box, instead of a tall block with a diamond beside it. It fills in once there is a prompt, and the arrow leans forward on hover.
- Top bar groups over the Home photo sit in dark rounded shelters with a faint edge, and the window buttons get one too, so they read as controls instead of loose words.
- The native app opens on Home instead of inside the last video; a question you already saw no longer pulls you off Home.
- Settings > Appearance: one click on a picture makes it Home's background, and a check mark shows which one is in use. The Preview and Pin buttons and the repeated Pinned labels are gone. Switches in Settings show a track, so on and off look different, and Home's background button no longer snaps back while one background is kept.
- The Rust crates share one version number, the app's.

## [0.1.2] - 2026-12-15

Signed and notarized macOS Apple silicon disk image (`kino-0.1.2-arm64.dmg`), with the zip and `latest-mac.yml` that in-app updates read.

### Added
- `check` names lopsided layouts (`lopsided`): what is almost centered, level, one size or evenly spaced, with the move in pixels that makes it exact; `check {fix:"auto"}` applies it.
- A video import says when the file is damaged (decoder errors, or a picture that stops before the stated length) with the file seconds, and `check` names a layer that shows a damaged part (`damaged_clip`).
- In-app updates on macOS from GitHub Releases, with a Settings section.
- Stage Themes: backdrop packs for the first screen, with an Appearance section in Settings.
- Recent videos with posters on the home screen, and videos grouped by folder on the Projects screen.
- Drag the playhead to scrub, slide a pointed range and comment on it.
- A Rust and GPUI rewrite of the engine and a native Mac app under `crates/` (built from source; this release is the Electron app).

### Changed
- The side panel is one Last activity feed, and stops, approvals and questions are also asked in the agent's chat.
- An agent asks for the real app before it draws an app's interface.

### Fixed
- A project switch is kept when the project list reloads during it.
- The interface fonts are no longer offered as fonts for videos.

## [0.1.1] - 2026-12-12

Signed and notarized macOS Apple silicon disk image (`kino-0.1.1-arm64.dmg`).

### Added
- `look {mode:"try", option?}` across CLI and MCP for inspecting rendered sketch and try clips, plus `move:"none"` documentation in `skills/kino/SKILL.md`.
- Fast `macos` CI job in `.github/workflows/ci.yml` to build the dashboard, compile all five native Swift helpers, and run Electron desktop shell and macOS platform smoke tests.
- Automated live preview test for playing video inputs on 3D script layers (`tests/script-preview-sandbox.test.mjs`).
- `SECURITY.md` vulnerability reporting policy and `CHANGELOG.md`.

### Changed
- Sketch loudness leveling now remuxes only the audio stream (`-c:v copy`) instead of re-rendering every video frame from scratch.

### Fixed
- Moves can now re-show a layer hidden by an earlier move without blanking its first appearance, while keeping independent drop-shadow animation channels separate.
- `check` bare-background coverage now recognizes full-frame `create_mask` groups accurately.
- Fixed an initial detached-video decode race at `t = 0` and prevented aborted mounts from poisoning the shared script library cache in `frontend/useScriptFrames.js`.

## [0.1.0] - 2026-12-11

First public early-alpha release, including the signed and notarized macOS Apple silicon disk image (`kino-0.1.0-arm64.dmg`).

### Added
- **Motion engine (`engine/`):** layers, keyframes and easings, text animations, 68 effects, masks, components, templates, captions, beat detection, optical-flow morph cuts, CSV bulk create, 24 `compose` recipes, and 63 `move` set pieces.
- **Agent interface (`backend/agent/`, `bin/kino.mjs`, `skills/kino/`):** 10 MCP tools within a 5,800-token budget, `kino` CLI, Claude Code and Codex plugins, Claude Desktop extension packaging (`npm run mcpb:pack`), and a quality checker with automated fixes.
- **Chat-first studio dashboard (`frontend/dashboard/`):** live stage preview, First-Open 3D composer, Studio Library, storyboard (`board`), approval stops and sketches, timeline, follow-agent views, revocable capability share links, and in-app chat launch for installed Claude Code, Codex, or Antigravity apps.
- **Exports and media pipeline (`backend/`):** MP4 (VideoToolbox and `libx264`), WebM, ProRes 4444 MOV (with alpha), GIF (Gifski), APNG, PNG, PNG sequences, Lottie, local voice isolation (DPDFNet, Apple sound isolation, RNNoise), audio ducking and loudness limiting, and video inputs on 3D script layers.
- **macOS desktop app and native helpers (`desktop/`, `scripts/release-mac.mjs`):** isolated Electron shell, signed and notarized arm64 DMG release pipeline (`npm run desktop:release`), and five native Swift helpers (`kino-voice`, `kino-cutout`, `kino-measure`, `kino-recorder`, `kino-frames`).

### Changed
- Decomposed engine, backend, and dashboard hotspots into focused domain modules, shared engine settings schema, and unified agent app adapters (`GLOSSARY.md`, `docs/code-map.md`).

### Security
- Updated dependencies with security advisories (`vite` 6.4.6, Electron 44.12.2, `ws`, `cross-spawn`), hardened local owner-token/origin and Electron preload/navigation boundaries, and finalized AGPL-3.0-only licensing and third-party notices.

[Unreleased]: https://github.com/bayshores/kino/compare/v0.2.2...HEAD
[0.1.1]: https://github.com/bayshores/kino/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/bayshores/kino/releases/tag/v0.1.0
