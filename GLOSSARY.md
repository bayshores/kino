# kino Glossary

Plain names for kino's domain concepts and its deepened modules. Use these terms across code, docs, tests, and architecture reviews.

## Core domain terms

- **Project**: One saved motion video workspace (metadata, revision history, and its current Document), stored atomically on disk by `backend/store.mjs`.
- **Document**: The versioned JSON data model of a Project (`engine/model.js`, `engine/schema.js`), holding Scenes, reusable main Scenes, Storyboard data, and check waivers.
- **Revision (`rev`)**: One monotonically numbered saved snapshot of a Document; writes check an expected revision to prevent silent overwrites.
- **Scene**: One timed canvas (`width`, `height`, `duration`, `fps`, background paint) holding ordered Layers and animations.
- **Layer**: One visual or sound item inside a Scene (text, shape, path, image, video, audio, group, mask, or Script Layer).
- **Script Layer**: A Layer drawn by a sandboxed JavaScript module (`setup`/`draw`) inside a no-network frame (`engine/scriptRuntime.js`).
- **Agent Verb**: One of the ten operations (`status`, `edit`, `check`, `look`, `inspect`, `render`, `library`, `history`, `notes`, `project`) through which coding agents drive kino via MCP or the `kino` CLI.
- **Brief**: The structured creative plan for a Project (`message`, `plays_on`, `made_from`, `look_sound`, `never`, `key_moment`, `idea`), saved in per-project agent state.
- **Storyboard (Board)**: The ordered shot plan saved on the Document (`board`), with crops, lengths, subject measurements, and approval freeze state.
- **Stop**: A checkpoint (`board`, `rough`, `color`, `sound`, or `critique`) where an agent pauses writes and waits for the person to approve, approve with notes, or request a redo.
- **Approval (`Q...`)**: A permission prompt for a gated action (large final render, deleting a scene, archiving a project, overwriting an export, large import, creating a Share Link, or crew budget) answered in the dashboard or recorded from chat.
- **Try Round (Tries)**: A side-by-side comparison of 2 to 4 rendered 2 s options or sketches for a moment, letting the person pick one or skip.
- **Look**: Visual inspection pictures rendered for agents (contact sheets, single frames, zooms, strips, source views, and storyboard pages).
- **Check Rule**: One automated quality gate or warning in `engine/quality/rules/` evaluated over a Scene's data or rendered frames; unwaived errors block a final render.
- **Render**: A draft or final export job (MP4, WebM, MOV, GIF, PNG, JPEG, or Lottie) queued and cached per Project.
- **Piece**: A saved group of Layers or a Scene stored in `<data>/pieces` (or exported as `.kinopiece`) for reuse across Projects.
- **Share Link**: An anonymous capability URL granting view, comment, or edit access to a Project without user accounts.
- **Crew**: Multi-agent coordination on a Project: per-agent turn budgets, lock claims over edited parts, and helper launches.
- **Live Presence**: Ephemeral in-memory state tracking each active agent's current call, stage outline, and unlooked building edits.

## Deepened modules

- **Dashboard Session**: Plain JavaScript module in `frontend/dashboard/` owning snapshot loads, live SSE replay, sequence and boot tracking, load tickets, busy guards, and dashboard actions behind a server/in-memory seam so React panes only draw.
- **Project Writes**: Deep backend module owning the file lock, atomic store write, media-use tracking, edit-focus capture, presence reconciliation, WebSocket broadcast, and dashboard publish for every project create, update, duplicate, and archive.
- **Check View**: Deep module in `engine/quality/` presenting one kino-native view of a Scene (sampled items, tweens, playback, media timing, sound facts) so all 38 Check Rules read one vocabulary without bypassing a hypothetical seam via `ctx.scene`.
- **Lottie Export**: Deep module in `backend/` turning a Scene into a Lottie composition behind one narrow interface, absorbing the composition builder from `backend/export.mjs` and trivial pass-through helpers.
- **Stops**: Deep module in `backend/agent/` owning stop rules, monotonic clock checks, per-project serialization, agent-state updates, waiter wakeups, and dashboard event publishing across agent verbs and dashboard routes.
- **Agent App Catalog**: Shared `engine/` module holding static facts for built-in launchable agent apps (kind, label, program, env variable, sign-in command, install URL, tool naming) consumed by backend, desktop, and dashboard.
- **Agent App Adapter**: Per-app backend module behind the provider seam in `backend/agent/providers/`, owning one app's command line, output line reader, failure sentences, and sign-in probe (Claude Code, Codex, Antigravity).
- **Settings Schema**: Shared `engine/` module owning dashboard setting defaults, allowed choices, numeric bounds, strict merge validation, forgiving disk load, and pure stop-rule derivation across backend, dashboard, and `engine/blocks/compose.js`.
