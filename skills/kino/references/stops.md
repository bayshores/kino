# Stops: showing the work and waiting

The brief comes first (direction reference); its examples include a checkpoint and an answer.

Contents: Stops · Asking · Their answer · Fresh-eyes check · After the storyboard · Finishing · Questions (and the sound-first pick)

## Stops

At a stop you show the person the work and wait. In order: `board` (the storyboard: from 8 s,
footage or graphics only), `rough`, `color` and `sound` (from 15 s). The person sets each to ask
or allow, and those lengths. Ask the storyboard before you build, the others when that pass is
done: `notes {action:"checkpoint", id:"rough"}` (`kind` or `stop` mean the same as `id`;
`critique` asks about a scene's open critic lines). kino answers one of:
- `skipped`, `allowed` (their settings or Auto mode let it pass: say in one line what you
  checked) or `passed` (unchanged since it passed): go on.
- `waiting_for_you` with `id` (C1) and `ask`: the person decides (even if their settings
  allow it, while the ask holds a treatment pick or guessed bans).
- refused: `brief_first`, or `bad_input` for a name that is no stop (nothing is made); for the
  storyboard `board_first`, `board_gap` or `open_items` (storyboard reference).

Before you ask (not the storyboard): a full `check` (no `scene`, no rule list) of this
revision with 0 errors, and your own `look`. "It looks right" is not a check.

**Auto mode.** The person can switch kino from Ask to Auto. These four stops then answer
`allowed (Auto mode)` at once, unless the brief sets the stop to `"wait"` (controls reference) or
the ask holds a choice only they can make. Turning it on also lets a waiting stop go on:
`C1 rough goes on: Auto mode is on` in your inbox. Nobody looked at the work, so say "allowed by
Auto mode", never "approved". Only the person switches the mode.

## Asking

- Send `ask` as written, plus up to 3 lines (what changed, where to look). Attach
  `look {mode:"sheet"}` (storyboard: `look {mode:"board"}`) when your app can send files.
- End your turn: `Waiting for you: the rough cut (C1)`. Until they answer, writes answer
  `{waiting:"C1"}`; reads, `look`, `check` and `notes` work.
- If your app cannot end its turn and be told later, wait for it like a question:
  `notes {action:"ask", id:"C1"}` returns the moment they answer (up to about a minute a call;
  `{status:"waiting"}` means call it again, its `next:`), with `read_as` and `words`. A shell:
  `kino notes ask id=C1` waits until they do. It only waits: you never answer, withdraw or skip
  a stop (a chat reply is recorded with `notes answer`). A stop never asked is `not_found`.
- While the board stop waits, send a revised board as an edit of `board` ops only (a refused
  one's `edit {retry, fix}` works too): it saves, and the receipt's `stop.ask` (with
  `stop.image`, the new style frame, when there is one) is the refreshed ask, shown in kino. Wait
  with `notes {action:"wait", id}`; the person answers once, at `stop.rev`.
- A stop closes by itself only when the work it showed changed (`lapsed`: check, ask again),
  the video lost that stop, or their settings or Auto mode allow it.

## Their answer

- "ok", "yes", "looks good", "go", "C1 yes": approve. Approval plus a change ("yes, warmer"):
  approve with notes. Only problems: redo.
- Unclear ("hmm", "maybe?"): ask once what they meant. Silence or an unrelated message is
  never an answer.
- Record it word for word with the ask's `rev`: `notes {action:"answer", id:"C1", rev:4,
  words:"<their reply>", read_as:"approve"}`. `id` may be a stop's name (`id:"board"`) for the stop that waits; `not_found` lists the stops asked. Then one line, `Read as: approve`: a receipt,
  not a second question.
- "Your call" about the treatment pick or the board's open items: `notes {action:"answer", id:"treatments", words:"<their words>", read_as:"your call"}` (`id:"board"` for the board). No quote is needed, and the answer lists what is now yours to decide; after one on the pick, the next call is your own `{pick, why}`, never `{pick, quote}`.
- After a redo, fix only what they named, `check`, and ask that stop again (a new id).
- An answer in kino shows in your inbox (`answered`): do not record it again. `reopened`: your
  reading was wrong; ask that stop again. A later stop that waited closes.
- Nobody there: only when your task itself says no person can answer during this run, record that
  line word for word: `notes {action:"answer", id:"C1", rev:4, words:"<that line of the task>",
  read_as:"no_person"}`. That covers the whole job: later stops and the final render's approval
  (`Q…`, which takes `no_person` too) are then recorded the same way by themselves, and each
  answer says so in one line. Status, the board and the final render's receipt say "not seen by a
  person", never approved: repeat which ones in your last message. It ends when a person writes or
  answers in the app. Never record `approve` for a stop nobody saw: in such a job kino keeps
  it as not seen. A chat answer always reads "told by the agent from chat". A file over the
  import limit is copied too while the disk keeps 5 GB free, and the receipt gives its size.
  Deleting, sharing and overwriting files still wait for a person.
- "stop asking" counts only on the stop whose ask offers it (the first of rough, color and
  sound): those three then pass for this video, never the storyboard or an approval.
- `Q…` ids are approvals: record a chat yes/no with `notes answer`, except those only the person's
  click allows (dashboard reference). Each answer counts toward
  the 10 replies (direction reference). Refused: an answer under 5 s after the ask
  (`too_fast`), one for an unseen revision (`stale_rev`: ask again).

## Fresh-eyes check before the storyboard ask

Before you ask, if your app can start a second agent, give it only the brief's lines, the
project id and this: "Read the storyboard with look {project, mode:"board", page} (every page;
change nothing). List where you would have to guess, and the top 3 problems you can see." Fix
the small ones yourself and add each to `calls` (edit `board`; they show as "my calls"). Only
questions for the person go out, in one message. At most 2 rounds. Then ask with
`fresh:"ran"`, or `fresh:"skipped"` when your app cannot start one. (After superpowers' builder-check prompt, obra/superpowers, MIT.)

## After the storyboard is approved

Build it in one call, `edit {ops:[{op:"compose", from:"board"}]}`: a layer per shot in board
order, board music kept; sent again it replaces only its board-* layers. kino keeps a copy of the
approved board: build to it. These lapse the approval: media, text, sound, pacing, follow, move,
music (or its file), shot order, a shot added or removed, a new open item; a cut, in-point or end
moved over 6 frames; a crop changed over 5% of the frame width. `board.lapsed` and `status` say
so: ask again (only changed shots show). A gap lapses it until covered. Smaller changes are logged
(`board.revisions`), as is adding or changing a text's `until` ('shot 3 words held until 5.5 s');
the words, font, size, y or fill still lapse. "Approve with notes": make the changes. After the
person answers rough, color or sound, only another song, media or shot list lapses it. Approved
with only "your call": fix what a viewer finds (cut a repeat), never waive it.

## Finishing

End every turn with one of: `Done: <file>`, `Done, with open questions: …` or
`Waiting for you: the rough cut (C1)`.

## Questions

A question with 2 to 4 answers (a length, a song, a wording) goes in the app and in the chat:
`notes {action:"ask", question, options:[{name, detail}], recommend:"A", context}`, or
`questions:[…]` (up to 4, shown one after another). Write it with its lettered answers in the chat
too (they may not have kino open), then `notes {action:"ask", id:"T1"}` waits (about a minute a
call; a shell: `kino notes ask id=T1`, in the background if your app can). Answers: a letter, their own
words (`other`) or `yours` (your call: decide). An answer given in the chat: `notes {action:"ask",
id:"T1", pick:"A", words:"<their words>"}` closes it in the app. The person can go back and change an
answer: the inbox then says `changed their answer (it was A ...)`; undo what the first one led to.
An ask while others wait is queued behind them (`T4 is queued behind T3 (1 ahead)`): the app shows
the first, the rest after it; at most 5 wait (a sixth is refused, `queue_full`). Its wait still
works. `notes {action:"withdraw", id:"T4"}` takes one back; a wait on it returns `withdrawn`.
Sound first: when `next:` says "sound first", `notes {action:"radio"}` makes 3 audio-only soundtracks they pick blind; after the pick, `notes {action:"radio", apply:"<id>"}` and cut the picture on its `song-*` cues.

People pick a picture or a sound better than words: for looks, cuts or songs give each option a
`clip`, a tile they play (still and muted until they press play): `{from, to, scene?}` (0.5 to 10 s
of this video, with its sound), `{ref:"yt:<id>"}` (a kept reference) or `{song:"<key>"}` (a measured song).

```json
{"tool":"notes","action":"ask","question":"Which opening?","options":[{"name":"Cold open","clip":{"from":0,"to":2}},{"name":"Title first","clip":{"from":2,"to":4}},{"name":"Slow build","clip":{"from":4,"to":6}}]}
```

Every pick (not skip or your call) is kept, with each option's measured facts, in `<data>/taste/choices.jsonl` (4 MB cap).
