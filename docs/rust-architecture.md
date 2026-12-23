# kino Rust and GPUI Architecture

This guide explains how the native Rust and GPUI rewrite of kino is organized, in plain English.
For a file-by-file directory table, see [docs/code-map.md](code-map.md).

## Why the crates are layered

Every piece of kino sits in a strict layer. Lower layers never import from higher layers. This
keeps core video math fast, easy to test on both Linux and macOS, and separate from macOS UI code.

```text
Layer 5: Desktop App & UI         kino-app -> kino-ui
                                      |
Layer 4: Agent & Interfaces       kino-cli, kino-mcp, kino-server -> kino-agent
                                      |
Layer 3: Media, GPU & macOS       kino-render-gpu, kino-audio, kino-ml, kino-platform
                                      |
Layer 2: Persistent Storage       kino-store
                                      |
Layer 1: Pure Core Engine         kino-quality, kino-blocks, kino-ops
                                  kino-audio-plan, kino-anim, kino-text, kino-geom
                                  kino-program, kino-schema (shared document types at the bottom)
```

### Layer 1: Pure Core Engine (9 crates)

These crates are pure Rust with no network, disk, or macOS windowing dependencies. Every change is
checked against frozen canonical fixtures by the `kino-parity` test crate (the pre-deletion
JavaScript reference lives at git tag `archive/js-reference`).

- **`kino-schema`**: Defines projects, scenes, layers, animations, paints, storyboards, settings,
  and Stage Theme metadata. Handles document validation and legacy migrations.
- **`kino-geom`**: Handles 2D and 3D transforms, bezier paths, shape math, SVG import, gradients,
  and bounding boxes.
- **`kino-text`**: Shapes real fonts using Rustybuzz and Skrifa, supports right-to-left text,
  measures glyph ink boxes, and computes counter and text-change schedules.
- **`kino-anim`**: Evaluates every layer at any frame time, including easing curves, presets,
  linked components, effects, and audio-reactive behaviors.
- **`kino-program`**: Checks the WGSL programs agents write (settings, loops, line-numbered
  mistakes) and turns them into full shaders with naga. It never touches the GPU.
- **`kino-audio-plan`**: Plans beat grids, song section cuts, speech alignment, captions, and
  music ducking before any audio samples are rendered.
- **`kino-ops`**: Applies document edits (adding layers, grouping, masking, bulk CSV creation,
  copy/paste) through strict validation rules.
- **`kino-blocks`**: Expands high-level creative building blocks (recipes, looks, moves, card
  decks, and footage assembly) into standard edits.
- **`kino-quality`**: Runs all 169 quality rules (31 errors, 92 warnings, 46 info), parallel
  scene checks, waivers, and automatic fixes.

### Layer 2: Persistent Storage (1 crate)

- **`kino-store`**: Saves and loads workspaces on disk using atomic writes (write to a temp file,
  then rename) and reentrant file locks so concurrent calls never corrupt data.

### Layer 3: Media, GPU, ML and macOS Platform (4 crates)

- **`kino-render-gpu`**: Draws frames on the GPU using WGPU and Metal with WGSL shaders, caches
  rasterized vectors, generates agent `look` contact sheets, and pipes raw frames directly into
  FFmpeg (plus Lottie, GIF/Gifski, and ZIP sequence export) with no Chromium process.
- **`kino-audio`**: Decodes media with Symphonia, resamples with Rubato, measures EBU R128
  loudness, mixes tracks with limiting, and plays live audio through `cpal`.
- **`kino-ml`**: Runs on-device models (ONNX Runtime, `nnnoiseless` voice cleanup, speech
  transcription, and embeddings) locally with no cloud upload.
- **`kino-platform`**: Wraps macOS system APIs for zero-copy CoreVideo/IOSurface video frames,
  bundled font registration, accessibility, native helpers, and consent-first app updates (release feed, signature check, swap on restart).

### Layer 4: Agent Service, Server, MCP and CLI (4 crates)

- **`kino-agent`**: Implements the ten agent tools (`status`, `edit`, `check`, `look`, `inspect`,
  `render`, `library`, `history`, `notes`, `project`), plus stops, briefs, storyboards, and crew. It also
  connects agents to kino and keeps their skill copies current (`setup.rs`, `connections.rs`).
- **`kino-server`**: Serves the agent tools, media, anonymous capability share links and the
  `kino watch` snapshot and stream over Axum HTTP, Server-Sent Events (SSE), and WebSockets. The
  native app does not use it for settings, approvals, notes or renders: it calls the service.
- **`kino-mcp`**: Speaks stdio JSON-RPC 2.0 to coding agents, serving the exact 10-tool catalog
  (`4,882 / 5,800` tokens, SHA-256 hash `1ec0c9ec433537b0`) and MCP preview payloads.
- **`kino-cli`**: Parses terminal commands and forwards verbs or runs local workflows (`serve`,
  `mcp`, `setup`, `doctor`, `watch`).

### Layer 5: Native Desktop App (2 crates)

- **`kino-ui`**: Builds the macOS interface in GPUI with shared sizing tokens, bundled typefaces
  (`IBM Plex Sans Condensed`, `JetBrains Mono` for code), Dark and Light themes, and an offscreen
  Metal PNG snapshot test harness.
- **`kino-app`**: Combines the GUI, embedded local server, CLI, and MCP server into one binary.

## Unified `kino` binary modes

Inside `kino.app/Contents/MacOS/kino` (built by `kino-app`), a single dispatcher
(`crates/kino-app/src/dispatch.rs`) picks the right mode from command-line arguments:

1. **Desktop app mode** (`kino`, or flags like `--theme light --width 1440 --height 900`):
   Starts the embedded Axum server and opens the native GPUI desktop window.
2. **CLI and agent verb mode** (`kino status`, `kino edit ...`, `kino serve`, `kino setup`,
   `kino doctor`, `kino watch`, `kino version`, `kino --help`):
   Runs directly in the terminal without opening a desktop window.
3. **MCP server mode** (`kino mcp`):
   Runs the stdio JSON-RPC 2.0 server that coding agents connect to (also used by
   `packaging/mcpb-manifest.json`).
4. **Headless Metal snapshot mode** (`kino --snapshot <path> [--theme dark|light|both] [--matrix]`):
   Renders Retina PNG screenshots offscreen through Metal without opening a window or stealing
   focus, used to verify layout alignment in CI and local checks.
   Add `--drive <script>` to interact offscreen: one step per line (`move x y`, `click x y`,
   `scroll x y dx dy`, `keys cmd-k`, `type text`, `wait ms`, `shot name`,
   `strip name frames every_ms`), coordinates in points. `strip` saves timed frames, which is
   how hover, press and transition motion is checked.
   Add `--data-dir <folder>` to play the script on that folder's real videos through the engine
   link (no local server is started, so an open kino is not disturbed); without it a fixture is used.

## Consolidated 1 + 1 + 3 desktop UX

The GPUI app collapses 27 older screens, tabs, and popovers into a calm, predictable layout:

- **1 Morphing Stage ("Your video")**: Automatically shifts between 5 states: `New Video` (with
  12 Stage Themes and one prompt card), `Live`, `Decision Overlay` (for stops,
  approvals, tries, and blind picks), `Reference`, and `Storyboard`.
- **1 Slim 3-View Drawer**: `Chat` (conversation and frame notes), `Activity` (live tool calls,
  turn diffs, inspected frames, and automatic multi-agent controls), and `Project` (brief, plan,
  checks, media, and renders). Folds to a `36px` edge rail after 2 minutes of inactivity.
- **3 Secondary Screens**: `Projects`, `Studio` (saved references), and `Settings` (6
  sections), plus lightweight overlays (`Cmd+K` / `:` Command Palette, `?` Shortcuts, Share
  Popover).

Everything under the video frame locks strictly to the video's left and right edges, the outer
window never scrolls, and every keyboard shortcut (`F1` to `F4`, `1` to `3`, `Cmd+K`, `:`) stays
compatible with existing workflows.

## Zero-migration compatibility with `store.json`

Upgrading from the Node backend to the Rust binary requires no workspace conversion:

- `kino-schema` reads and writes the exact same `DOCUMENT_VERSION` JSON format and preserves every
  unknown or legacy field during round-trips.
- `kino-store` stores untouched projects as `serde_json::value::RawValue`, so opening or editing
  one project never parses or rewrites the other projects in `store.json`. Call costs stay `O(1)`
  whether a workspace holds 1 project or 20 (`crates/kino-store/tests/perf_budget.rs`).
- Existing `media/`, `agent/`, `project-history/`, share tokens, and `.kinopiece` zip archives
  work identically without migration (`crates/kino-store/tests/legacy_roundtrip.rs`).
