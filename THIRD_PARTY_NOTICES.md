# Third-Party Notices

kino itself is licensed under [AGPL-3.0-only](LICENSE). It bundles or integrates the third-party
software, models, fonts and media listed below under their respective licenses. Full license texts
ship inside the repository and inside the packaged Mac app under `Contents/Resources/licenses/`.

## Desktop Runtime and Bundled Media Tools

- **Electron** (MIT) and **Chromium** (BSD / third-party open-source licenses): full notices ship in
  `licenses/electron-LICENSE.txt` and `licenses/LICENSES.chromium.html` in the Mac app (from
  `node_modules/electron/dist/`).
- **FFmpeg 9.0.2** (GPL-2.0-or-later build with x264, no non-free flags) and **x264 r3222**
  (GPL-2.0-or-later): built from source; corresponding source archives, OpenPGP verification records
  and licenses ship in `Contents/Resources/sources/` and `Contents/Resources/licenses/`.
- **libvpx 1.17.0** (BSD-3-Clause) and **Opus 1.6.1** (BSD-3-Clause): built from source with
  corresponding source archives and licenses in `Contents/Resources/sources/` and `licenses/`.
- **Gifski 1.34.0** (AGPL-3.0-or-later, PNG-only build): built from source with vendored Rust crate
  sources and license metadata (`gifski-cargo-crates.json`) in `Contents/Resources/sources/` and
  `licenses/`.
- **pkgconf 2.5.1** (ISC, BSD-4-Clause, BSD-2-Clause, MIT; build-only): source archive and license
  kept in `Contents/Resources/sources/` for build reproducibility.
- **sharp / @img/sharp-libvips** (Apache-2.0 / LGPL-3.0-or-later and component licenses, pulled when
  optional `@huggingface/transformers` is installed): see
  [backend/licenses/sharp-libvips-NOTICES.md](backend/licenses/sharp-libvips-NOTICES.md),
  [backend/licenses/LGPL-3.0.txt](backend/licenses/LGPL-3.0.txt) and
  [backend/licenses/GPL-3.0.txt](backend/licenses/GPL-3.0.txt). Upstream source:
  https://github.com/lovell/sharp-libvips and https://github.com/libvips/libvips.

## Bundled Script Libraries and Ported Code

- **Three.js** (MIT): bundled in `dist/script-libraries/` with `dist/script-libraries/LICENSE`.
- **Rive Canvas (`@rive-app/canvas-advanced-single`)** (MIT): bundled in `dist/script-libraries/`
  with [backend/licenses/rive-wasm-LICENSE.txt](backend/licenses/rive-wasm-LICENSE.txt).
- **ArtCraft Team (FilmCraft, EffectCraft, SoundCraft)** (MIT OR Apache-2.0,
  https://github.com/storytold): ported algorithms in `backend/voice-chain.mjs`,
  `engine/animation.js`, `engine/audioDucking.js`, `engine/behavior.js`, `engine/blocks/move.js`,
  `engine/easing.js`, `engine/effects/colorMatch.js`, `engine/morphCut.js`,
  `engine/quality/rules/motion.js` and `engine/textTiming.js`. Full MIT notice in
  [backend/licenses/artcraft-LICENSE-MIT.txt](backend/licenses/artcraft-LICENSE-MIT.txt).
- **perfect-freehand** (MIT, Copyright (c) 2021 Stephen Ruiz Ltd): full notice in
  [engine/pen.js](engine/pen.js).
- **rough.js** (MIT, Copyright (c) 2019 Preet Shihn): full notice in
  [engine/hatch.js](engine/hatch.js).

## Fonts

All bundled and built-in catalog fonts are licensed under the **SIL Open Font License 1.1 (OFL-1.1)**:

- **Inter**, **Montserrat** and **Noto Serif** (bundled project fonts):
  [assets/fonts/README.md](assets/fonts/README.md), `assets/fonts/OFL.txt`,
  `assets/fonts/Montserrat-OFL.txt`, `assets/fonts/NotoSerif-OFL.txt`.
- **Bricolage Grotesque**, **DM Mono** and **JetBrains Mono** (bundled dashboard UI fonts):
  [frontend/dashboard/fonts/README.md](frontend/dashboard/fonts/README.md),
  `frontend/dashboard/fonts/BricolageGrotesque-OFL.txt`, `frontend/dashboard/fonts/DMMono-OFL.txt`,
  `frontend/dashboard/fonts/JetBrainsMono-OFL.txt`.
- **Open-foundry catalog** (Velvetyne, Collletttivo, independent SIL OFL 1.1 designers, downloaded
  on demand from pinned commits with SHA-256 verification): full OFL-1.1 texts and attributions in
  `assets/foundry-fonts.json`.

## Speech, Audio and Vision Models (Downloaded on First Use)

- **DPDFNet** by Ceva (Apache-2.0) and **sherpa-onnx** by k2-fsa (Apache-2.0): see
  [assets/voice/README.md](assets/voice/README.md) and `assets/voice/Apache-2.0.txt`.
- **ONNX Runtime** (MIT) and **RNNoise** (BSD-3-Clause): see
  [assets/voice/README.md](assets/voice/README.md).
- **whisper.cpp** (MIT) and OpenAI Whisper weights (MIT): optional local speech transcription.
- **@huggingface/transformers** (Apache-2.0), **LAION-CLAP** (`clap-htsat-unfused`, weights
  Apache-2.0, original code CC0) and **SigLIP** (`google/siglip-base-patch16-224`, weights
  Apache-2.0): optional local embeddings (see [docs/bundled-tools.md](docs/bundled-tools.md)).

## Sound Library, Artwork and Test Fixtures

- **Built-in sound library** (`assets/sound-library.json`, downloaded on first use with SHA-256
  checks): CC0 1.0 sound effects (Kenney, OpenGameArt, BigSoundBank) and CC BY 4.0 music by Kevin
  MacLeod (`incompetech.com`).
- **App icon reflections** (`scripts/icon-art.py`): uses Blender's `studio.exr` (CC0 HDRI by Greg
  Zaal, Poly Haven).
- **README demo clips** (`docs/demos/ride.gif` and `docs/demos/reel.gif`): incorporate stock video
  clips from Mixkit (https://mixkit.co) under the Mixkit Stock Video Free License. These two demo
  GIFs are excluded from kino's AGPL-3.0 license and may not be redistributed as standalone stock.
- **Test fixtures** (not shipped in the Mac app): Sintel trailer clip (Copyright Blender Foundation,
  CC BY 3.0, [tests/fixtures/footage/SOURCES.md](tests/fixtures/footage/SOURCES.md)), LibriSpeech
  speech clip (CC BY 4.0, [tests/fixtures/speech/SOURCES.md](tests/fixtures/speech/SOURCES.md)),
  Rive animation fixture (MIT, [tests/fixtures/rive/SOURCES.md](tests/fixtures/rive/SOURCES.md)).
