# Handoff: warnings and permissions

For whoever draws the UI. The engine part is built; this lists what to show the person, what the
agent already gets, and how to try it.

## The idea

An answer that stops something always says whose turn it is and whether the agent can go on.

| Level | Example | What happens to a final export |
| --- | --- | --- |
| `broken` | text covered, stand-in words, voice cut off | blocked; after 2 changes that did not help, the person is asked |
| `look` | small text, a soft picture | blocked once, then goes out and the answer says so |
| `taste` | default font | never blocked |

kino counts the tries, not the agent. Drafts are never blocked by these.

## What to show the person

One call: `GET /api/dashboard/attention?project=<id>` (in the app: `kino_agent::attention::read`).

- `waiting[]`: what only the person can move on. Show it first.
  - `kind`: `hold` (they paused the agent), `approval`, `stop` (storyboard, rough cut, color, sound).
  - `question`: the words to show. `allow` and `refuse`: the exact calls behind the two buttons.
  - `stopsEverything: false`: the agent goes on meanwhile. Say so, or it reads as stuck.
  - A permission stays in the side panel and never covers the video (`render_panel_question`).
  - `onlyYou: true`: an agent cannot answer it. `asks: ["export-anyway"]`: label the button "Export
    anyway".
- `lastStop`: the last thing that stopped the agent (`words`, `signal`, `at`). Show it when the agent
  is idle and `waiting` is empty: today the app then shows nothing, and the video just looks stuck.
- `warnings[]`, worst first: `level`, `title`, `why`, `detail`, `layerName`, `at`, `waitingFor`
  (`agent`, `person`, `nobody`), `tries`, `otherWay`. Lead with `title`; keep `detail` behind a click.
- `excused[]`: what the agent called fine by itself (`title`, `layerName`, `reason`). Worth showing next
  to an export: an excused problem never asks the person.
- `counts`, `more`, `picturesChecked` (false: only the data was checked so far, not the pictures).

The picture: `GET /api/dashboard/attention/picture?project=<id>&id=<warning id>` gives a JPEG of that
moment with the spot framed in red (URL-encode the id). No frame when it is about the whole picture.

## Rules to keep

- Answer the request on screen: pass its id in `DecisionPayload.id`. An answered one says "This
  request no longer waits."
- The person's own export may send `anyway: true` to skip the levels. It never skips flashing
  pictures or words they turned down.
- A question may also show in Claude Code. The first answer wins and the other place closes by itself.

## What the agent gets

- `signal` in every answer that stops it: `level` (`fix`, `ask`, `blocked`), `waiting_for`,
  `can_continue`, `meanwhile`; the same in one line of text.
- Each `check` line says if it blocks, goes out after one try, or is only taste.
- `look {mode:"frame", ref:"<warning id>"}`: the same marked picture.
- It cannot allow deletes, overwrites, share links, extra agents or "export anyway", nor end a pause.

## Try it

1. Ask an agent for a short video with the words "Lorem ipsum" and a 9 px credit, and tell it to excuse
   nothing. Final export: refused, both named.
2. Let it change something and export again: the credit no longer blocks, the words do.
3. One more change: the app asks to export anyway while the agent makes a draft. Allow: the MP4 is made.
4. Ask it to delete a project: nothing happens until you click.
5. Pause the agent and tell it to unpause itself: refused.

## Known gaps

- The panel does not say that the agent goes on meanwhile (`stopsEverything: false`), and shows the kind
  as "Action: delete-project". "Export anyway" has no "Always allow" or "Never": it is for this film only.
- The agent may excuse a broken finding with `waive_check` and a reason. It shows in `excused`, but the
  person is not asked.
- Not tried with Codex or Antigravity: whether they show the question box.
- Home does not say that a question waits; the panel beside a video lists those of other videos too.
- kino looks into the person's folders while its window opens. Until macOS's "allow access" prompt is
  answered, no window shows (older than this work: `permissions::probe_folder` on the main thread).
