# Testing

How kino is tested in the pure-Rust workspace. Every feature and its evidence is recorded in
[COMPATIBILITY.md](../COMPATIBILITY.md).

## Running the tests

```sh
cargo test --locked -p <crate>                                           # tests for a crate you touched
cargo test --locked --workspace                                          # full Rust workspace test suite
cargo fmt --all -- --check                                               # formatting check
cargo clippy --locked --no-deps --workspace --all-targets -- -D warnings # zero-warning clippy gate
```

All tests run with zero Node.js dependency and use isolated temporary data directories (never your
real workspace or running app). In CI (`.github/workflows/ci.yml`), tests split across six jobs:

- **`fmt-and-guards` (Linux):** zero em-dash (U+2014) scan, repo-rules guard (zero legacy JS
  directories, strict Cargo layer checks, valid markdown links), code health, unused dependencies
  (`cargo machete`), and `cargo fmt --all -- --check`.
- **`core-engine` (Linux):** pure-Rust Layer 1 and Layer 2 crates (`kino-schema`, `kino-geom`,
  `kino-text`, `kino-program`, `kino-anim`, `kino-audio-plan`, `kino-ops`, `kino-blocks`, `kino-quality`,
  `kino-store`, `kino-parity`).
- **`clippy` (macOS):** full workspace clippy with `-D warnings`.
- **`render-audio-ml` (macOS):** Metal GPU compositor, audio DSP, local ML, and macOS platform
  bridges (`kino-render-gpu`, `kino-audio`, `kino-ml`, `kino-platform`), plus the two
  `kino-parity` tests that need Metal: golden pictures and the cost of real tool calls.
- **`agent-server-mcp-cli` (macOS):** agent service, HTTP/SSE/WS server, MCP surface + 5,800-token
  budget check, and CLI (`kino-agent`, `kino-server`, `kino-mcp`, `kino-cli`).
- **`gpui-ui-snapshots` (macOS):** native GPUI desktop UI, unified binary dispatch, and offscreen
  Metal PNG snapshots (`kino-ui`, `kino-app`).

## Code health

```sh
python3 scripts/code-health.py              # check; each problem says what to do
python3 scripts/code-health.py --update     # after removing old problems: lower the record
python3 scripts/code-health.py --self-test  # prove that each check still catches its problem
```

It fails on new files over 1,000 lines, functions over 200 lines, copied functions, public code
that nothing uses, and a few banned patterns. Tests do not count, except for copies.
`scripts/code-health.json` records the problems that were there first: they may shrink, not grow.
When you fix or move one, the check fails until you run `--update` and commit the record, so that
it cannot come back. `--update` never raises a number. To raise one, edit it by hand and add the reason under `why`,
with its section and key: `"files crates/kino-agent/src/look.rs": "The reason."`

## Frozen parity and golden frames

`crates/kino-parity` holds canonical fixtures captured from the archived JavaScript reference
(`archive/js-reference`), including 80+ golden PNG frames (`crates/kino-parity/fixtures/golden-frames/`),
38 golden schema scenes (`crates/kino-schema/tests/fixtures/golden-scenes.json`), a real legacy
Node workspace (`crates/kino-store/tests/fixtures/legacy-store/`), and expected outputs for
geometry, text, animation, audio plans, ops, blocks, 63 moves, and quality rules:

```sh
cargo test --locked -p kino-parity
cargo test --locked -p kino-store --test legacy_roundtrip
```

`golden_gpu_parity` (macOS) draws every golden picture and fails when one differs more from its
reference than `crates/kino-parity/fixtures/golden-frame-limits.json` allows. After a change you
meant to make, copy the new numbers from its message into that file.

## Performance and token budgets

- **Store and call efficiency (`O(1)` budget):** `crates/kino-parity/tests/call_budget.rs` (macOS)
  makes real tool calls with 1 and 20 projects and holds them to
  `crates/kino-store/tests/fixtures/perf-budget.json`. `crates/kino-store/tests/perf_budget.rs`
  counts the store operations below them.
- **MCP tool-list token budget:** verifies the exact 10-tool catalog stays within the 5,800-token
  budget and matches its SHA-256 hash:

```sh
cargo test --locked -p kino-mcp default_ten_tools_match_exact_catalog_and_token_budget -- --nocapture
```

- **Skill op-sheet sync:** verifies `skills/kino/references/fields.md` covers every agent op:

```sh
cargo test --locked -p kino-cli skill_fields_reference_lists_all_agent_operations
```

## Headless Metal UI snapshots

The native GPUI desktop app renders Retina PNG frames offscreen through Metal without opening a
window or stealing focus:

```sh
cargo test --locked -p kino-ui --test headless_render
cargo run --release -p kino-app -- --snapshot /tmp/kino-snap.png
```

Pass `--drive <script>` to exercise clicks, drags, shortcuts, and motion strips offscreen, or set
`KINO_KEEP_SNAPSHOT_DIR=/tmp/kino-snaps` during `headless_render` to inspect every rendered screen.

`ui_rules` (a `kino-ui` unit test) reads the UI source for layout that shifts on hover or pick.
A line that must break a rule says why: `// steady-layout: allow <reason>`.

## Packaging verification

Build and verify the macOS app bundle without touching `/Applications/kino.app`:

```sh
./scripts/package-macos-app.sh --out /tmp/kino-verify.app
codesign --verify --deep --strict --verbose=2 /tmp/kino-verify.app
/tmp/kino-verify.app/Contents/MacOS/kino doctor
/tmp/kino-verify.app/Contents/MacOS/kino --snapshot /tmp/kino-snap.png
rm -rf /tmp/kino-verify.app /tmp/kino-snap.png
```

## Isolated media and ML tests

Tests never download models or play audio (`KINO_VOICE_DOWNLOAD=0`, `KINO_MUSIC_DOWNLOAD=0`,
`KINO_LOOK_DOWNLOAD=0`, `KINO_PAINT_DOWNLOAD=0`, `KINO_DEPTH_DOWNLOAD=0`, `KINO_DRAWN_DOWNLOAD=0`,
`KINO_FOLLOW_DOWNLOAD=0`, no `cpal` playback during automated tests). Voice denoising (`nnnoiseless` RNNoise), audio mixing (`kino-audio`), speech/song-band/burned-text/clip-damage checks
(`kino-quality`, `kino-agent`), soundtrack search (`soundtrack_finder.rs` with local HTTP and
`yt-dlp` stubs), and VP9 `.webm` cutout alpha decoding (`move_op.rs`) all run locally on generated
synthetic fixtures.
