# Changelog

All notable changes to kino are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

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

[Unreleased]: https://github.com/bayshores/kino/compare/v0.1.1...HEAD
[0.1.1]: https://github.com/bayshores/kino/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/bayshores/kino/releases/tag/v0.1.0
