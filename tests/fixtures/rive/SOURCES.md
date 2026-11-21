# Rive test fixtures

Two Rive files from the Rive web runtime's repository <https://github.com/rive-app/rive-wasm>,
downloaded on 2026-11-21 and kept unchanged. That repository is under the MIT license
(Copyright (c) 2020-2021 Rive; the full text is in `backend/licenses/rive-wasm-LICENSE.txt`).

## truck.riv

`wasm/examples/parcel_example/truck.riv` (last changed in commit `7ad2b415e606`), 19,760 bytes,
SHA-256 `631cd4c477cdbeaa7e69399aa4641b6abaf2f3f9da88f1206348a47d313d43cb`. One artboard with a
van on a red ground and three animations: `bounce`, `idle`, `curves`. The tests draw it as a real
Rive file in a script layer.

## hosted_png_asset.riv

`js/test/assets/hosted_png_asset.riv` (last changed in commit `0eaf42d69bd9`), 253 bytes,
SHA-256 `a827cdb0e25d5d07cb8cbe36a921d775ea9ca7dc466a90e2b2ed5c65d307d852`. Its one picture is
not inside the file: Rive's player would download it from Rive's servers. The tests use it for the
refusal of a file that needs the internet.
