<div align="center">

# kino

**An open-source motion design engine that coding agents drive.**<br>
Claude Code, Codex, Antigravity or any MCP client makes the video. You watch, approve, undo and leave notes.

[![Alpha v0.2.2](https://img.shields.io/badge/alpha-v0.2.2-FF6B4A?style=flat-square&labelColor=111111)](https://github.com/bayshores/kino/releases/tag/v0.2.2)
[![CI](https://github.com/bayshores/kino/actions/workflows/ci.yml/badge.svg)](https://github.com/bayshores/kino/actions/workflows/ci.yml)
![License: AGPL-3.0](https://img.shields.io/badge/license-AGPL--3.0-FF6B4A?style=flat-square&labelColor=111111)
![macOS arm64](https://img.shields.io/badge/macOS-arm64-FF6B4A?style=flat-square&labelColor=111111)
![Rust + GPUI](https://img.shields.io/badge/Rust-GPUI-FF6B4A?style=flat-square&labelColor=111111)
![MCP: 10 tools](https://img.shields.io/badge/MCP-10%20tools-FF6B4A?style=flat-square&labelColor=111111)
![No account](https://img.shields.io/badge/account-none-FF6B4A?style=flat-square&labelColor=111111)

</div>

## Made with kino

<table>
<tr>
<td colspan="2"><img width="100%" src="docs/demos/launch.gif" alt="Native macOS GPUI kino dashboard playing a motion graphics cut live on Metal, with the real-time timeline, layer tracks, transport controls, and agent activity drawer"></td>
</tr>
<tr>
<td colspan="2"><b>Native macOS GPUI dashboard.</b> Live Metal playback of a kino cut alongside the real-time timeline, layer tracks, and agent turn history.</td>
</tr>
<tr>
<td width="50%"><img width="100%" src="docs/demos/ride.gif" alt="A kinetic typography and motion graphics spot rendered in kino: giant MOTION type pushing through into architectural light streaks, FRAME BY FRAME, a whip-pan into a chromatic ribbon shader behind CUT CLEAN., and a zoom-blur into MOVE FAST."></td>
<td width="50%"><img width="100%" src="docs/demos/reel.gif" alt="A studio montage open rendered in kino: moonlit seascape breaks into a turning 3D ring of tiles from nine procedural Stage Theme loops while STUDIO '26 assembles inside it, then transitions into MADE WITH KINO"></td>
</tr>
<tr>
<td><b>Kinetic spot.</b> Rendered natively in kino with <code>push-through-type</code>, <code>whip-pan</code>, a GPU <code>chromatic-ribbon</code> shader, <code>rgb-split-hit</code>, <code>zoom-blur</code>, and <code>light-sweep</code>.</td>
<td><b>Montage open.</b> One shot breaks into a turning 3D ring of nine original Stage Theme loops (<code>tile-ring</code>) while the title flies together (<code>assemble</code>).</td>
</tr>
</table>

Each clip is rendered natively with kino on macOS Metal from the `kino` command line (the same
verbs an agent calls), using bundled SIL OFL fonts and kino's original procedural Stage Theme
loops. No external stock footage.

## What you get

- **Agents do the editing.** Ten MCP tools, a `kino` command line and a skill file. The whole
  tool list is capped at 5,800 tokens, and no answer is over about 8,000. Type what you want in
  the app and kino starts your own Claude Code, Codex or Antigravity (no plugin, no setup); the
  crew screen starts Claude Code or Codex helpers within a budget you set.
- **A quality checker.** 28 errors that block a final render and 111 warnings (reading time,
  contrast, flashing, safe zones, timing), each with a fix the agent can apply.
- **Building blocks.** One `compose` op builds a whole promo from beats and a brand kit: 24
  recipes, 3 transitions, 5 looks, a 6x6 slot grid, relative timing, variants and templates.
  The `move` op adds one of 63 designed set pieces (whip pan, zoom-through, word-by-word captions).
- **The full engine.** Layers, keyframes and easings, text animations, 68 effects, masks,
  components, templates, captions, beat detection, and bulk create from a CSV.
- **Exports.** MP4, WebM, MOV (ProRes 4444, also transparent), GIF, APNG, PNG, PNG sequences and
  Lottie, rendered natively on Metal via WGPU and piped straight into FFmpeg or Gifski.
- **Footage.** Imported videos are split into shots. `look source` shows a clip's whole frame
  with its crop, and a storyboard (`board`) lists every shot for you to approve before the build.
- **Sound.** Volume fades, ducking under a voice-over, voice isolation on your computer, brief-driven
  soundtrack search, and a limiter on the exported mix.
- **Local and private.** No signup, login or billing. Sharing uses view, comment and edit links
  you can revoke.

## Quick start

### Install `kino.app` (macOS arm64)

Download `kino.app` from [GitHub Releases](https://github.com/bayshores/kino/releases) and drag it
into `/Applications`. The packaged app bundles its native binary (`kino.app/Contents/MacOS/kino`),
macOS helpers, fonts, Stage Themes, and media tools.

### Build from source

You need a current **Rust toolchain** (`cargo`, Rust 2024 edition), **macOS 14+**, Xcode command-line
tools (`swiftc` for native macOS helpers), **FFmpeg** 5.1 or newer (with the `scdet` and `signalstats`
filters), and **Gifski**:

```sh
brew install ffmpeg gifski
cargo run --release -p kino-app          # build and open the native Mac app
./scripts/package-macos-app.sh           # assemble and sign target/bundle/kino.app
```

| Command | What it does |
|---|---|
| `cargo run --release -p kino-app` | Builds and opens the native macOS GPUI app with the local server in-process |
| `cargo run --release -p kino-app -- mcp` | Runs the native stdio MCP server (`status`, `edit`, `check`, `look`, `render`, etc. work the same way) |
| `./scripts/package-macos-app.sh` | Builds and signs `target/bundle/kino.app` (pass `--bundle-ffmpeg` or `--symlink-ffmpeg`, or `--sign "<identity>"` for Developer ID signing) |
| `./scripts/release-macos-app.sh` | Builds a signed, notarized `kino.dmg` for distribution (needs a Developer ID certificate) |
| `cargo test --workspace` | Runs unit, integration, parity, MCP budget, and headless Metal UI tests across every Rust crate |

The app opens on the dashboard, which shows what the agent is doing. Nobody edits by hand: you
answer approvals and stops, leave notes on the frame, hold agent writes, or undo an agent's turn.
Projects are saved in `~/Library/Application Support/kino/data`. Settings, data folders and
rendering: [docs/running.md](docs/running.md).

## Connect an agent

**In the app, with nothing to set up.** Open kino, pick Claude Code, Codex or Antigravity under
the prompt box and type what you want. kino starts the program you already have installed, signed
in the way you already are there (your own subscription), with kino's tools for that chat only.
kino has no login of its own and reads no token. Details and limits:
[docs/connect-an-agent.md](docs/connect-an-agent.md#in-the-kino-app).

**From the agent's own app** (a plugin or an MCP server entry). In the Mac app, open Settings,
Agents and click **Connect**. Or run `kino setup` using the installed app binary (or `cargo run -p kino-app --`):

```sh
/Applications/kino.app/Contents/MacOS/kino setup --dry-run   # preview changes without writing
/Applications/kino.app/Contents/MacOS/kino setup             # connect Claude Code / Codex and install the skill
```

`setup` finds Claude Code and Codex, asks before every change, adds kino's MCP server and copies
the kino skill. It never opens an agent's login or credential files.

- **Claude Code plugin:** `/plugin marketplace add /path/to/kino`, then `/plugin install kino@kino`
- **Codex:** `codex mcp add kino -- /Applications/kino.app/Contents/MacOS/kino mcp`. Codex started in this folder
  finds the skill at `.agents/skills/kino`.
- **Cursor and VS Code:** Settings, Agents, Add opens the app's own install prompt with kino's MCP server (no file to edit). Each row shows a dot once that app has called kino.
- **Any other MCP client:** run `/Applications/kino.app/Contents/MacOS/kino mcp` (or `kino mcp` once on `PATH`) as a stdio server.

The same verbs work from a terminal once `kino` is on your `PATH` (or via `/Applications/kino.app/Contents/MacOS/kino`):

```sh
kino status
kino edit '[{"op":"update_layer","layer":"title","properties":{"fill":"#ff5500"}}]'
kino look sheet                                  # prints the path of the saved PNG
kino render start quality=final && kino render wait
```

The ten tools, the checker and the CLI: [docs/connect-an-agent.md](docs/connect-an-agent.md).
Agent instructions: [skills/kino/SKILL.md](skills/kino/SKILL.md).

## How it works

kino is a layered Rust workspace (`crates/`). Lower layers never import from higher layers.
Full architecture guide: [docs/rust-architecture.md](docs/rust-architecture.md).

<p align="center"><img width="100%" src="docs/architecture.png" alt="kino native Rust and GPUI 5-layer workspace architecture: AI coding agents and native macOS GPUI app over Layer 4 (MCP, CLI, agent service, server), Layer 3 (WGPU/Metal GPU, audio, local ML, macOS platform), Layer 2 (atomic store and parity), and Layer 1 (8 pure-Rust core crates)"></p>

| Folder | What it holds |
| --- | --- |
| `crates/kino-schema` .. `kino-quality` | Pure-Rust core engine (8 crates): document schema, geometry, text shaping, animation, audio planning, edit ops, building blocks, and 155 quality rules |
| `crates/kino-store`, `kino-parity` | Atomic workspace storage (`store.json`, media, agent state, `.kinopiece`) and frozen parity fixtures |
| `crates/kino-render-gpu`, `kino-audio`, `kino-ml`, `kino-platform` | WGPU/Metal compositor and streaming export, Symphonia/Rubato/cpal audio, local ONNX/voice ML, and macOS native Swift/CoreVideo bridges |
| `crates/kino-agent`, `kino-server`, `kino-mcp`, `kino-cli` | The ten agent tools, Axum HTTP/SSE/WS server, stdio JSON-RPC MCP server, and CLI |
| `crates/kino-ui`, `kino-app` | Native GPUI desktop app and unified `kino` binary entrypoint |
| `assets/`, `packaging/`, `scripts/` | Bundled fonts, Stage Themes, licenses, macOS plist/MCPB metadata, and shell packagers |
| `skills/kino/` | The agent skill and per-topic reference sheets |

Which crate does what: [docs/code-map.md](docs/code-map.md).

## Checks

```sh
cargo fmt --all -- --check
cargo clippy --locked --no-deps --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo test --locked -p kino-mcp default_ten_tools_match_exact_catalog_and_token_budget
cargo run --release -p kino-app -- --snapshot /tmp/kino-snap.png
```

More: [docs/testing.md](docs/testing.md). Every feature and its evidence: [COMPATIBILITY.md](COMPATIBILITY.md).

## Status

kino is in **alpha** (`v0.2.2`).

Built: the native Rust engine, Metal GPU renderer, audio DSP, local ML, all ten MCP agent tools,
155 quality rules, building blocks, 63 moves, native GPUI dashboard, stops and storyboard,
brief-driven soundtrack search, and live agent presence. The plan and what is left:
[docs/agent-first-plan.md](docs/agent-first-plan.md). The pre-deletion JavaScript implementation
is preserved in git history under tag `archive/js-reference`.

## Docs

| Doc | What it covers |
|---|---|
| [docs/rust-architecture.md](docs/rust-architecture.md) | Layered crate architecture, binary modes, and zero-migration storage |
| [docs/code-map.md](docs/code-map.md) | Which crate and folder does what, for a first change |
| [docs/running.md](docs/running.md) | Running from source, data folders, rendering settings, the Mac app |
| [docs/connect-an-agent.md](docs/connect-an-agent.md) | Agent setup, the ten tools, quality checks, the CLI |
| [docs/testing.md](docs/testing.md) | Tests, frozen parity fixtures, and headless Metal snapshots |
| [AGENTS.md](AGENTS.md) | Rules and commands for contributors and coding agents working on kino |
| [docs/bundled-tools.md](docs/bundled-tools.md) | The FFmpeg, Gifski, kino-voice and kino-cutout builds inside the Mac app |
| [COMPATIBILITY.md](COMPATIBILITY.md) | The evidence ledger |

## Provenance

The voice cleanup chain, equal-power fades, audio ducking, shot color match, speed-matched joins
of `speed_jump`, text range selector and wiggly shape, octave wiggle noise, move alignment, spring
and back-out easings, and morph cut optical flow (implemented in `crates/kino-anim`,
`crates/kino-audio-plan`, `crates/kino-blocks`, `crates/kino-quality`, and `crates/kino-ml`) are
ported from the ArtCraft Team's FilmCraft, EffectCraft and SoundCraft
([github.com/storytold](https://github.com/storytold)), MIT OR Apache-2.0, Copyright (c) the
ArtCraft authors (full MIT notice in
[assets/licenses/artcraft-LICENSE-MIT.txt](assets/licenses/artcraft-LICENSE-MIT.txt)); each ported
piece names its source file.

## License

[AGPL-3.0-only](LICENSE). Full third-party license notices and source pointers live in
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). Inter, Montserrat, Noto Serif,
IBM Plex Sans Condensed, Plus Jakarta Sans,
DM Mono, JetBrains Mono, Unbounded, and Bodoni Moda keep their SIL Open Font Licenses
([assets/fonts](assets/fonts/README.md), [assets/licenses/Unbounded-OFL.txt](assets/licenses/Unbounded-OFL.txt),
[assets/licenses/BodoniModa-OFL.txt](assets/licenses/BodoniModa-OFL.txt)).
Animated GIF encoding links the [`gifski`](https://github.com/ImageOptim/gifski/blob/main/LICENSE)
(AGPL-3.0-or-later) and `imagequant` (GPL-3.0-or-later, [assets/licenses/GPL-3.0.txt](assets/licenses/GPL-3.0.txt))
Rust crates in `kino-render-gpu` (compatible with kino's AGPL-3.0-only), and the external `gifski`
CLI is also supported. Voice isolation uses the DPDFNet
model by Ceva and sherpa-onnx by k2-fsa (both Apache-2.0, the model downloaded on first use),
ONNX Runtime (MIT) and the RNNoise model (BSD-3-Clause) ([assets/voice](assets/voice/README.md)).

## Legal notice

**Your media and rights.** kino runs locally on your computer. Default built-in libraries and web
searches use open-licensed Creative Commons and Wikimedia Commons sources. Optional external tools
(such as user-installed `yt-dlp`) run only when you provide a URL or explicitly request an external
source. You are solely responsible for ensuring you hold all required rights or permissions before
importing, modifying or publishing any third-party video, audio, font or other media.

**No affiliation.** kino is an independent open-source project. It is not affiliated with, endorsed
by or sponsored by Lux Optics Incorporated, Kino AI, Apple Inc., Anthropic, OpenAI, Google LLC,
YouTube or any other third-party company, product or trademark holder mentioned in this repository.
