# kino Glossary

Plain names for kino's domain concepts and its deepened modules across the 5-layer Rust workspace
(`crates/kino-schema` through `crates/kino-app`; full map in [docs/code-map.md](docs/code-map.md)).
Use these terms across code, docs, tests, and architecture reviews.

## Core domain terms

- **Project**: One saved motion video workspace (metadata, revision history, and its current Document), stored atomically on disk by `crates/kino-store`.
- **Document**: The versioned JSON data model of a Project (`crates/kino-schema`), holding Scenes, reusable main Scenes, Storyboard data, and check waivers.
- **Revision (`rev`)**: One monotonically numbered saved snapshot of a Document; writes check an expected revision to prevent silent overwrites.
- **Scene**: One timed canvas (`width`, `height`, `duration`, `fps`, background paint, optional `colorSpace`) holding ordered Layers and animations.
- **Layer**: One visual or sound item inside a Scene (text, shape, path, image, video, audio, group, mask, 3D camera, or Script Layer).
- **Script Layer**: A Layer drawn by a sandboxed script module (`setup`/`draw`) inside a no-network offscreen host (`crates/kino-platform/swift/kino-script-host.swift`, `crates/kino-agent/src/script_frames.rs`).
- **Agent Verb**: One of the ten operations (`status`, `edit`, `check`, `look`, `inspect`, `render`, `library`, `history`, `notes`, `project`) through which coding agents drive kino via MCP (`crates/kino-mcp`) or the `kino` CLI (`crates/kino-cli`).
- **Brief**: The structured creative plan for a Project (`message`, `plays_on`, `made_from`, `look_sound`, `never`, `key_moment`, `idea`), saved in per-project agent state (`crates/kino-agent/src/brief.rs`, `brief_save.rs`).
- **Storyboard (Board)**: The ordered shot plan saved on the Document (`crates/kino-schema/src/board.rs`), with crops, lengths, subject measurements, and approval freeze state.
- **Stop**: A checkpoint (`board`, `rough`, `color`, `sound`, or `critique`) where an agent pauses writes and waits for the person to approve, approve with notes, or request a redo.
- **Approval (`Q...`)**: A permission prompt for a gated action (large final render, deleting a scene, archiving a project, overwriting an export, large import, creating a Share Link, or crew budget) answered in the dashboard or recorded from chat (`crates/kino-agent/src/approvals.rs`). In Auto mode most of them go on by themselves; only the person switches the mode.
- **Try Round (Tries)**: A side-by-side comparison of 2 to 4 rendered options, sketches, or sound auditions for a moment, letting the person pick one or skip (`crates/kino-agent/src/tries.rs`, `try_clips.rs`).
- **Look**: Visual inspection pictures rendered for agents (contact sheets, single frames, zooms, strips, source views, and storyboard pages) by `crates/kino-agent/src/look.rs` and `crates/kino-render-gpu/src/look.rs`.
- **Check Rule**: One automated quality gate, warning, or info finding in `crates/kino-quality/` (170 rules: 31 errors, 93 warnings, 46 info) evaluated over a Scene's data or rendered frames; unwaived errors block a final render.
- **Render**: A draft or final export job (MP4, WebM, MOV, GIF, APNG, PNG, JPEG, or Lottie) queued and cached per Project (`crates/kino-agent/src/render.rs`, `crates/kino-render-gpu/src/export.rs`).
- **Piece**: A saved group of Layers or a Scene stored in `<data>/pieces` (or exported as `.kinopiece`) for reuse across Projects (`crates/kino-store/src/pieces.rs`, `crates/kino-agent/src/pieces.rs`).
- **Share Link**: An anonymous capability URL for watching or commenting on a Project without user accounts (`crates/kino-store/src/shares.rs`, `crates/kino-server/src/viewer.rs`).
- **Crew**: Multi-agent coordination on a Project: per-agent turn budgets, lock claims over edited parts, and live step tracking (`crates/kino-agent/src/crew.rs`).
- **Live Presence**: Ephemeral in-memory state tracking each active agent's current call, stage outline, and unlooked building edits (`crates/kino-agent/src/crew.rs`, `crates/kino-server/src/sse.rs`).

## Deepened modules across the 5-layer workspace

- **Document & Edit Engine (Layer 1)**: `crates/kino-schema` and `crates/kino-ops` own the plain-data project format, validation, legacy migrations, and transactional edit application, alongside `kino-program`, `kino-geom`, `kino-text`, `kino-anim`, `kino-audio-plan`, `kino-blocks`, and `kino-quality`.
- **Check View (Layer 1)**: `crates/kino-quality/src/check_view.rs` presents one kino-native view of a Scene (sampled items, animations, playback, media timing, sound facts) so all 170 Check Rules share one vocabulary.
- **Settings Schema (Layer 1)**: `crates/kino-schema/src/settings.rs` owns dashboard setting defaults, allowed choices, numeric bounds, strict merge validation, forgiving disk load, and stop-rule derivation across `kino-agent`, `kino-server`, and `kino-ui`.
- **Project Writes (Layer 2 & 4)**: `crates/kino-store` (`store.rs`, `atomic.rs`, `lock.rs`) and `crates/kino-agent` (`edit.rs`, `project.rs`) own the file lock, atomic `store.json` write, revision checks, media-use tracking, and live broadcast via `crates/kino-server`.
- **Lottie Export (Layer 3)**: `crates/kino-render-gpu/src/lottie.rs` turns a Scene into a Lottie composition behind one narrow interface alongside the WGPU/Metal compositor (`compositor.rs`) and FFmpeg streaming pipe (`ffmpeg_pipe.rs`).
- **Stops (Layer 4)**: `crates/kino-agent/src/stops.rs` (with `stop_answer.rs`, `stop_lines.rs`, `stop_wait.rs`) owns stop rules, per-project serialization, agent-state updates, waiter wakeups, and dashboard event publishing.
- **Agent App Catalog & Adapters (Layer 4)**: `crates/kino-agent/src/providers.rs`, `provider_models.rs`, `connections.rs`, and `setup.rs` hold static facts, command-line builders, output line readers, failure sentences, sign-in probes, and model/effort discovery for launchable agent apps (Claude Code, Codex, Antigravity).
- **Dashboard Shell & Live Bridge (Layer 5)**: `crates/kino-ui` (`shell.rs`, `state.rs`, `live_bridge.rs`) and `crates/kino-app` (`runtime.rs`, `dispatch.rs`) own workspace snapshots, live engine events, command dispatch, and the native macOS GPUI views.
