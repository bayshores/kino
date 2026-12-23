# Rive test fixture

One Rive file from the Rive web runtime's repository <https://github.com/rive-app/rive-wasm>,
downloaded on 2026-11-21 and kept unchanged. That repository is under the MIT license
(Copyright (c) 2020-2021 Rive; the full text is in `assets/licenses/rive-wasm-LICENSE.txt`).

## truck.riv

`wasm/examples/parcel_example/truck.riv` (last changed in commit `7ad2b415e606`), 19,760 bytes,
SHA-256 `631cd4c477cdbeaa7e69399aa4641b6abaf2f3f9da88f1206348a47d313d43cb`. One artboard with a
van on a red ground and three animations: `bounce`, `idle`, `curves`. Native tests draw it as a
real `.riv` file in a script layer (`crates/kino-agent/src/media_import.rs` and
`crates/kino-agent/src/model_files/call_tests.rs`).
