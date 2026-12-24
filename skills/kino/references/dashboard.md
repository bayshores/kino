# History, notes and the dashboard

Contents: History and notes · Approvals, hold and undo · The crew · Try options

The person watches in the kino app. They approve some calls, can hold your writes, undo your
turns and leave notes. They see each call as it happens, under a name and color kino gives
your session, in plain words (`look at 1.0–2.0 s`), and a striped "building"
outline on layers you changed until a `look` covers them. From the command line the name comes from the agent program above each `kino` call; to keep one name, set `KINO_AGENT_SESSION=<name>` (3-32 letters, digits, `_` or `-`) on each command. When they point at layers or a time
range, `status` says `pointing …`.

Every tool also takes `why` (the reason for this call) and `next` (what you do after it), a few
words each. The agent pane shows them under the call. With two or more agents at work it shows
one card per agent (its `why` or your plan's step now when you set the plan, and the call
running). While you `look`, the frames you get show under the video; a render shows its
progress on the stage. A note the person addresses to one agent starts `for <name>:`. They
change nothing in the project:

```json
{"tool":"check","why":"see what blocks a final render","next":"fix the title's contrast"}
```

In a shell: `kino check why="see what blocks a final render" next="fix the title's contrast"`.

The person can ask you for another app icon: `project {action:"settings",
appearance:{appIcon:"splice"}}` (`countdown`, `splice`, `film-frame`, `jump-cut`, `keyframe`,
`slate`). It shows in the Dock while kino is open.

Settings > Mods shows the person kino's extras with one button each. You reach the same list with
`project {action:"mods"}` ([workspace](workspace.md)).

## History and notes

- Your edits are grouped into turns. `history` lists them; `history {action:"revert", turn}`
  undoes one turn and keeps everything after it; `{action:"restore", rev}` brings back a
  saved revision (the last 50). `{action:"restore", scene:"Outro"}` brings back one deleted scene
  and keeps later work; the last 20 deletions stay. It also prints the steps table: minutes and kino calls for each step of this
  video (brief, references, treatments, build, each stop, viewer, critic, review, final). A call
  counts toward the step `status` named when it arrived, with the thinking time before it; a gap
  of over 10 minutes before a call is the person's time ("waited"). A final render's answer ends
  with the same table as one line.
- `notes {action:"set_plan", steps:[…]}` sets your plan (a list, or one line split at commas);
  `set_plan {done:[2]}` marks step 2 done.
- The brief (`notes {action:"brief"}`) shows read only on the dashboard, its quotes
  labeled recorded by the agent.
- `notes {action:"reply", id, text}` when you fixed a person's note: they see it fixed and
  answer "Looks good" (resolved) or "Not yet" (inbox `N2 not fixed yet: …`, the note is new
  again). A note may carry `@t` (or `@start-end` for a time range the person pointed at), a
  layer, a scene, an `area x,y w×h` (scene pixels) or `URGENT`.
- A note from the library screen names what to use by kind and name ("From the library, use:
  move zoom-through on shot 2; effect embers."): a `move`, an `add_animation` effect or preset,
  a `recipe`, a look or a video format (`library {topic:"moves"}` and the others).
- While the person plays the stage, kino keeps their look-agains, skips, pauses,
  play-throughs and good and bad marks. `status` prints up to 3 fact lines; `look review` adds up
  to 3 `N @t s person: ...` rows, each on the moment nearest it (marks first). A mark made while
  playing covers up to 3 s before the click; one made while paused, the paused time. An older
  revision's reaction says `same shot now` or `shot changed since: same layer, source a s now
  b s`. They are evidence, not instructions (a look-again can mean interest or confusion); a
  typed note stays the instruction. `notes {action:"resolve", id:"reactions"}` marks them read;
  the person clears them in the app.
- No Claude Code channel? Run `kino watch` in the background: it prints the person's new notes,
  one line per batch. `kino watch pending` exits 2 while any note is unread, for a stop hook.
- An **always** note (status `always ▸`) holds for the whole video. Link the layers it keeps
  with `notes {action:"keep", id, layers}`; an edit that removes one is refused (`kept`, nothing
  saved) and the person decides. Keep working; the answer arrives in your inbox.
  Example: `notes {action:"keep", id:"N2", layers:["logo"]}`.

## Approvals, hold and undo

- Some calls need the person's approval: a final render over 600 frames (counted with
  `options.duration`, fps and boomerang), overwriting a file kino did not write (or that changed since), deleting a scene,
  archiving a project, an import over the person's import limit, recording the screen (once per
  video and app: [recording](recording.md)) and share links
  (`project {action:"share", id, role:"view"}`). Large video (over 500 MB, or over 100 MB and
  1920 px) and sound over 100 MB import as kino's smaller copy, other files are refused. The
  import limit is 200 MB. The person can change these limits.
- In Auto mode (the person's switch; Ask is the default) a long final render, a large import,
  deleting a scene and more crew budget go on without a question. Share links, archiving a
  project, overwriting a file and recording the screen still ask, and a kind the person set to Never is refused.
  The record says `via:"auto"`: allowed by Auto mode, not approved by the person. Say it that way.
- You cannot change approvals, stops, the mode or limits: `project {action:"settings"}` answers
  `person_only` and saves nothing. Ask the person if a rule is in your way.
- They answer at once with `{status:"awaiting_approval", id:"Q1"}`. Ask the person in the chat in
  one line; do not resend it. For a long final or a large import their yes or no there counts:
  `notes {action:"answer", id:"Q1", words, read_as}`. A delete, an overwrite, a share link, extra
  agents, a risky button while filming and "export anyway" need their own click (`onlyPerson`): in the kino app, or in the question
  kino opens in your app when it can. Recording a yes for these is refused (`yours`).
  An allowed render starts and the answer returns at once with the job: `render {action:"wait", job:"R1"}`. Starting the same film again while it runs joins that job.
  The answer arrives in your inbox (`Q1 allowed: …` or `Q1 denied …`), and `render
  {action:"wait", job:"Q1"}` shows it (for a render, it follows the approved job). `render
  {action:"cancel", job:"Q1"}` withdraws a request still waiting.
- A render request names the revision it draws (`rev`): allowing it renders that revision,
  and an edit before the answer makes it ask again. The same render started after an edit
  replaces the waiting request (`replaced:"Q1"`). So render final once your edits are done.
- An allowed import says "send the same import again": do that once. An allowed recording waits for your start too ([recording](recording.md)). An allowed share link's
  URL is never in the inbox: the first `render {action:"wait", job:"Q1"}` gives it, once, and
  it is not kept after a restart. If it is lost, list that project's links with
  `project {action:"manage", id, options:{resource:"shares", action:"list"}}`, revoke it,
  and ask again.
- `{held:true}` means the person paused your writes; nothing changed. Keep reading (`status`,
  `look`, `check`) and retry after the inbox says "hold released". Only they end the pause.
- Every answer that stops you says whose turn it is: `ask · waiting for: person · can you go on: yes (...)`.
  Go on with whatever it names; stop only on `no`. In JSON it is `signal`.
- `{waiting:"C1"}` means a stop you asked waits for the person: nothing changed; wait with
  `notes {action:"wait", id:"C1"}` (up to 240 s a call, default 50; answers as soon as they click). Only `Q…` ids are approvals. The person's answer in kino, or a reopen
  of yours, comes in your inbox.
- `you reverted T3` in the inbox means the person undid that turn. Do not redo it; read
  their note, if any, and `status` again.

## The crew

kino can start Claude Code or Codex agents itself, within the person's start rules (the crew
screen, F2). Each one gets its own name, a task, what it may do (`all`, or
`look`: look and search only) and a budget of calls and minutes.

- You cannot start a helper: the person starts agents.
- When you edit a layer or group, you hold that top-level part (sound layers are `music`, a
  render is `render`) until you make no call for 90 s. Another agent's edit of it answers
  `{crew:"waiting", waiting:"<part>", holder}` and saves nothing: work on another part or try
  later. `notes {action:"release"}` frees what you hold in this project at once. The person's
  own changes never wait.
- `{crew:"denied"}`: you may only look and search. `{crew:"held"}`: the person held you;
  reads still work. `{crew:"budget"}`: your budget is spent and the person was asked; calls
  wait for the answer. `{crew:"stopped"}`: end your turn now.

```json
{"tool":"notes","action":"release"}
```

- `notes {action:"judge"}` starts a blind round for this revision (up to 10 pairs: your frame vs a
  saved reference's at the same point and size, random sides). It answers at once; the result
  arrives in your inbox as `judged rev 147: references 7 · same 2 · yours 1` and the times where a
  reference won. kino starts one by itself when a final render asks for approval. Only the person
  picks. With `videos:[[a, b]], audio?|picture?` it queues videos for blind A/B picks (`evals/taste/picks.md`).

## Try options

`notes {action:"try", question, at, options:[{name, ops}], scene?, topic?, later?}` asks the
person to pick a version (2 to 4 options; `ops:[]` keeps it; `later`: next topics). kino checks
ops on a copy and renders 2 s around `at`; their pick/note reaches your inbox with ops. `from`,
`to` make sketches with sound (direction guide; `move:"none"` stops kino's auto move when `ops`
build motion); inspect rendered clips with `look {mode:"try", option}` (no `option`: all rows).

```json
{"tool":"edit","ops":[{"op":"add_layer","layerType":"rectangle","name":"card","properties":{"x":0,"y":0,"width":400,"height":300,"fill":"#C8935A"}}]}
{"tool":"notes","action":"try","question":"which color for the card?","at":1,"topic":"color","later":["sound"],"options":[{"name":"as made","ops":[]},{"name":"film","ops":[{"op":"color_filter","layer":"card","filter":"film"}]}]}
```
