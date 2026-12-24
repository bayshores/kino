# Running kino

How to run kino from source, where it keeps your files, and how native GPU rendering and the
macOS app behave. The short version is in the [README](../README.md#quick-start).

## Run locally

Requires a current **Rust toolchain** (`cargo`, Rust 2024 edition), **macOS 14+**, Xcode
command-line tools (`swiftc` for native macOS helpers), and **FFmpeg** (5.1 or newer, with `scdet`
and `signalstats`) and **Gifski** on your `PATH`:

```sh
brew install ffmpeg gifski
cargo run --release -p kino-app          # build and open the native GPUI Mac app
cargo run --release -p kino-app -- serve # run the local HTTP/SSE/WS server only
cargo run --release -p kino-app -- mcp   # run the stdio MCP server
```

The embedded server binds to loopback (`127.0.0.1`) by default and needs no account. Optional
environment variables are listed in `.env.example`.

**Where files live**

| Item | Location (`~/Library/Application Support/kino/`) |
|---|---|
| Projects and media | `data/` (`store.json`, `media/`, `agent/`, `project-history/`, `pieces/`) |
| Agent exports | `exports/` |
| App settings | `data/settings.json` |
| Live server discovery | `runtime.json` |

Override the data directory for isolated runs or tests with `MOTION_DATA_DIR=/path/to/dir` and
`KINO_RUNTIME_FILE=/path/to/runtime.json`. Back up the whole `data/` folder to keep documents with
their media, history and agent state.

## Rendering

Exports, `look` contact sheets, and dashboard previews are drawn natively on the GPU via
`crates/kino-render-gpu` (WGPU + Metal shaders) and piped directly into FFmpeg (for MP4, WebM, MOV,
APNG), Gifski (for GIF), PNG sequences, or native Lottie JSON with no browser or external raster
process.

- **Video encoder (MP4):** Auto tries macOS VideoToolbox (`h264_videotoolbox`) and falls back to
  `libx264` when needed.
- **Video quality (MP4):** Standard (14 Mbit/s at 1080p30, more for 4K and 60 fps), High (twice that),
  Smaller file (half). A final export uses High unless Smaller file is chosen: grain needs it, and
  flat pictures spend less.
- **Render cache:** configurable in Settings (default 512 MB), with oldest-first eviction so disk
  usage stays bounded.
- **Audio mix:** decoded via Symphonia, resampled with Rubato, loudness-measured via EBU R128,
  ducked and limited in `crates/kino-audio`, and played live via `cpal` on the same clock as the
  stage preview.

## The Mac app

`cargo run --release -p kino-app` (or opening `/Applications/kino.app`) launches the native GPUI
desktop window with the local server running in-process.

- **Closing and quitting** happen at once: every change is an agent operation already persisted
  atomically to `store.json`.
- **Concurrent saves** serialize through reentrant file locks in `crates/kino-store` so parallel
  CLI, MCP, and dashboard operations never corrupt workspace files.
- **Updates.** The installed Mac app checks GitHub Releases on launch (toggleable under Settings >
  Updates, or via **kino -> Check for Updates...**). Updates wait for your approval before
  downloading and before restarting; running from source stays offline. Set `KINO_DISABLE_UPDATE=1`
  to disable update checks for a session.
- **Agents.** Settings > Agents connects Claude Code, Codex, Cursor, and VS Code directly to
  `kino.app/Contents/MacOS/kino mcp` and copies the bundled skill.

## Packaging and releasing

On a macOS arm64 host:

1. Optional static media tools: run `bash scripts/build-macos-tools.sh --build` once to build
   pinned FFmpeg, ffprobe, Gifski, and all 7 Swift helpers under the ignored `.local/macos-tools/`
   (see [bundled-tools.md](bundled-tools.md) for source pins, SHA-256 verification, and licenses).
2. Optional web-sandbox script libraries (Three.js + Rive): run
   `bash scripts/fetch-script-libraries.sh` once to populate `.local/script-libraries/`.
3. Assemble and ad-hoc sign `target/bundle/kino.app`:

```sh
./scripts/package-macos-app.sh                 # ad-hoc signed bundle with Swift helpers, fonts, themes, licenses
./scripts/package-macos-app.sh --bundle-ffmpeg # also bundle static ffmpeg, ffprobe, gifski (verifies system-only dylibs)
```

For local development only, `--symlink-ffmpeg` symlinks host media binaries into the bundle.

To build signed, notarized release artifacts under `target/release-files/`
(`kino-<version>-mac-arm64.dmg`, `kino-<version>-mac-arm64.zip`, and `kino-update.json`):

```sh
bash scripts/release-macos-app.sh
```

This requires a Developer ID Application certificate in your keychain and notary credentials stored
once with `xcrun notarytool store-credentials kino` (override with `--notary-profile`). Pass
`--skip-notarize` to stop after signing. The version is read from the root `Cargo.toml`. To test
an update locally, serve the zip and feed from a local folder and launch with
`KINO_UPDATE_FEED=<feed url>`.

Publishing a release on GitHub also starts `.github/workflows/linux-release.yml`: about 15 minutes
later it adds `kino-<version>-linux-x86_64.tar.gz` and its `.sha256`, which `scripts/install.sh`
downloads. For a release that lacks them: `gh workflow run linux-release.yml -f tag=v<version>`.
