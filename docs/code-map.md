# Where to make a first change

Which crate and folder does what, for a first code change. For how the layers connect, see
[docs/rust-architecture.md](rust-architecture.md). Domain terms live in [GLOSSARY.md](../GLOSSARY.md).

## Rust workspace map

| Path | Responsibility |
| --- | --- |
| `crates/kino-schema/` | Plain-data project format, validation, normalization, legacy migrations, Stage Theme metadata, and settings schema |
| `crates/kino-geom/` | 2D and 3D transforms, bezier paths, shape primitives, paint gradients, SVG import, bounding boxes, and seeded randomness |
| `crates/kino-text/` | Font registry, Rustybuzz/Skrifa text shaping, Unicode BiDi, line layout, glyph outlines, counters, and text-change schedules |
| `crates/kino-program/` | Agent-written GPU programs: reads their settings, adds the shared WGSL functions, bounds their loops, and reports mistakes by line |
| `crates/kino-anim/` | Easing curves, animation presets, layer evaluation at any time, effects catalog, behaviors, linked components, and render trees |
| `crates/kino-audio-plan/` | Music beat grids, section maps, speech alignment, caption timing, audio ducking, sound placement, and mix plans |
| `crates/kino-ops/` | Document edit engine: applying scene, layer, animation, grouping, masking, component, SVG, clipboard, and bulk CSV operations |
| `crates/kino-blocks/` | Creative building blocks: recipes, transitions, looks, moves, deck dealing, footage assembly, and format presets |
| `crates/kino-quality/` | All 170 quality rules (31 errors, 93 warnings, 46 info), parallel `CheckView`, pixel analyzers, speech/song-band/burned-text/clip-damage rules, waivers, and auto-fixes |
| `crates/kino-store/` | Atomic zero-migration storage for `store.json`, media files, agent state, shares, history, `.kinopiece` zips, and `O(1)` perf budgets |
| `crates/kino-parity/` | Pure-Rust frozen parity test harness verifying core engine, store, moves, and golden frames with zero Node dependency |
| `crates/kino-render-gpu/` | WGPU/Metal GPU compositor, WGSL shaders, LUTs, raster cache, `look` contact sheets, streaming FFmpeg pipe, Lottie, GIF/Gifski, and ZIP export |
| `crates/kino-audio/` | Audio decoding (Symphonia), resampling (Rubato), EBU R128 loudness analysis, DSP mixing, WAV export, and live `cpal` playback |
| `crates/kino-ml/` | Local on-device ML: ONNX Runtime sessions, voice enhancement (`nnnoiseless`), speech transcription, song splitting, and catalog embeddings |
| `crates/kino-platform/` | macOS native bridge: CoreVideo/IOSurface zero-copy video surfaces, AppKit shell, bundled fonts, accessibility, the app updater (`updater.rs`, `update_package.rs`), and Swift helpers (`crates/kino-platform/swift/`) |
| `crates/kino-agent/` | Core agent service powering all ten verbs (`status`, `edit`, `check`, `look`, `inspect`, `render`, `library`, `history`, `notes`, `project`), stops, briefs, storyboards, soundtrack finder, crew, and connecting agents to kino (`setup.rs`, `connections.rs`) |
| `crates/kino-server/` | Axum HTTP API (`src/routes/`, one file per topic): agent tools, media, share links and their viewer, the `kino watch` snapshot and event stream (SSE), WebSocket collaboration, and auth guards |
| `crates/kino-mcp/` | Stdio JSON-RPC 2.0 MCP server holding the exact 10-tool catalog (under 5,800 tokens, held by a test) and chat preview |
| `crates/kino-cli/` | Command-line parser and HTTP client for all ten agent verbs plus `serve`, `mcp`, `setup`, `doctor`, and `watch` |
| `crates/kino-ui/` | Native GPUI desktop interface: Home, the editor (stage, timeline, side panel), Settings, dark and light themes, and headless Metal snapshot tests ([how it looks and behaves](rust-gpui-ux-spec.md)) |
| `crates/kino-app/` | Single unified `kino` binary entrypoint routing between Desktop GUI, CLI/MCP/Server subcommands, and headless `--snapshot` capture |
| `assets/` | Bundled fonts (`assets/fonts/`), Stage Theme packs (`assets/stage-themes/`), voice/audio/music vectors, licenses (`assets/licenses/`), and test fixtures (`assets/test-fixtures/`) |
| `packaging/` | macOS app metadata (`Info.plist`, `entitlements.plist`) and MCPB v0.3 desktop extension bundle manifest (`mcpb-manifest.json`) |
| `scripts/` | macOS packaging (`package-macos-app.sh`, `release-macos-app.sh`), the Linux download (`package-linux.sh`) and its installer (`install.sh`), zero-Node tool and script-library builders (`build-macos-tools.sh`, `fetch-script-libraries.sh`), and icon/theme generators |
| `skills/kino/` | The agent skill (`SKILL.md`) and per-topic reference sheets (`references/`). `.agents/skills/kino` symlinks here for Codex |
| `skills/launch-video/` | The skill that turns a repository link into its launch video, linked the same way |

## A first change

For example, change a new rectangle's defaults in `crates/kino-schema/src/layer.rs`, then ask an
agent to add a rectangle and watch it on the dashboard. Existing documents keep their saved
properties. Native desktop UI tokens and theme colors live in `crates/kino-ui/src/theme.rs`.

The pre-deletion JavaScript implementation is archived in git history at tag `archive/js-reference`.
