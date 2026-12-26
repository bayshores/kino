# Third-Party Notices

kino itself is licensed under [AGPL-3.0-only](LICENSE). It bundles or integrates the third-party
software, crates, Swift helpers, web-sandbox libraries, models, fonts, and media listed below under
their respective licenses. Full license texts ship inside the repository and inside the packaged
Mac app under `Contents/Resources/licenses/` and `Contents/Resources/fonts/`.

## Native Desktop Runtime, Graphics, and Rust Dependencies

- **GPUI (`gpui`, `gpui_platform`)** by Zed Industries (Apache-2.0): native GPU-accelerated macOS
  desktop interface framework (https://github.com/zed-industries/zed).
- **wgpu** by the gfx-rs developers (MIT OR Apache-2.0): cross-platform Metal-backed GPU compute
  and rasterization engine (https://github.com/gfx-rs/wgpu).
- **Sparkle 2** by the Sparkle Project (MIT): consent-first macOS app update framework configured
  with automatic downloads disabled (https://sparkle-project.org).
- **resvg** and **usvg** (MIT OR Apache-2.0) and **tiny-skia** (BSD-3-Clause): vector SVG parsing
  and 2D software rasterization.
- **gifski** (`gifski` 1.34, AGPL-3.0-or-later) and **imagequant** (`imagequant` 4.4.1,
  GPL-3.0-or-later, transitive dependency of `gifski`): animated GIF quantization and encoding
  compiled into `kino-render-gpu` (compatible with kino's AGPL-3.0-only under AGPL-3.0 Section 13;
  full GPL-3.0 text in [assets/licenses/GPL-3.0.txt](assets/licenses/GPL-3.0.txt)).
- **skrifa**, **read-fonts**, and **kurbo** (MIT OR Apache-2.0), plus **rustybuzz** (MIT): font
  loading, OpenType shaping, and Bezier path geometry.
- **symphonia** (MPL-2.0), **rubato** (MIT), **ebur128** (MIT), and **cpal** (Apache-2.0): audio
  decoding, resampling, loudness metering, and playback.
- **ort** (MIT OR Apache-2.0), **nnnoiseless** (BSD-3-Clause), and **tokenizers** (Apache-2.0):
  ONNX Runtime bindings, RNNoise speech denoising, and tokenizer support.
- **option-ext** (MPL-2.0) and **webpki-roots** (CDLA-Permissive-2.0): platform directory helpers
  and Mozilla TLS root certificates.
- **axum**, **tokio**, and **tower-http** (MIT), plus **reqwest**, **clap**, **serde**,
  **serde_json**, **rayon**, **objc2**, and Apple framework bindings (`objc2-foundation`,
  `objc2-app-kit`, `objc2-av-foundation`, `objc2-core-media`, `objc2-core-video`, `objc2-metal`,
  `objc2-io-surface`) (MIT OR Apache-2.0).

## Bundled Media Tools and macOS Helpers

- **FFmpeg** (GPL-2.0-or-later build with x264, no non-free flags; or LGPL-2.1-or-later when built
  without GPL codecs) and **x264** (GPL-2.0-or-later): media encoding, muxing, and probing
  (`ffmpeg`, `ffprobe`). Full GPL-3.0 text in [assets/licenses/GPL-3.0.txt](assets/licenses/GPL-3.0.txt);
  when bundled from source, corresponding source archives, verification records, and licenses ship
  in `Contents/Resources/sources/` and `Contents/Resources/licenses/`.
- **libvpx** (BSD-3-Clause) and **Opus** (BSD-3-Clause): WebM video and audio codecs used with
  FFmpeg.
- **Gifski** (`gifski` 1.34, AGPL-3.0-or-later) and **imagequant** (`imagequant` 4.4.1,
  GPL-3.0-or-later): high-quality animated GIF encoding, compiled into `kino-render-gpu` and
  optionally bundled as an external `gifski` binary.
- **macOS Swift Helpers** (`kino-script-host`, `kino-recorder`, `kino-cutout`, `kino-measure`,
  `kino-frames`, `kino-voice`, `kino-browser`, `kino-apps`): first-party kino helpers licensed under
  AGPL-3.0-only, linked against Apple system frameworks (AppKit, WebKit, AVFoundation, Vision, VideoToolbox,
  ScreenCaptureKit).
- **pkgconf** (ISC, BSD-4-Clause, BSD-2-Clause, MIT; build-only): kept in build provenance
  archives when building bundled media tools from source.

## Web-Sandbox Script Libraries and Ported Code

- **Three.js (`three`)** (MIT): 3D WebGL scene library loaded inside the isolated
  `kino-script-host` sandbox (fetched into `.local/script-libraries/` via
  `scripts/fetch-script-libraries.sh` and bundled into `Contents/Resources/script-libraries/`).
- **Rive Canvas (`@rive-app/canvas-advanced-single`)** (MIT): `.riv` vector animation runtime
  loaded inside the isolated `kino-script-host` sandbox; full license in
  [assets/licenses/rive-wasm-LICENSE.txt](assets/licenses/rive-wasm-LICENSE.txt).
- **ArtCraft Team (FilmCraft, EffectCraft, SoundCraft)** (MIT OR Apache-2.0,
  https://github.com/storytold): ported motion, audio, and color algorithms. Full MIT notice in
  [assets/licenses/artcraft-LICENSE-MIT.txt](assets/licenses/artcraft-LICENSE-MIT.txt).
- **perfect-freehand** (MIT, Copyright (c) 2021 Stephen Ruiz Ltd): variable-width stroke outline
  algorithm. Full MIT notice in
  [assets/licenses/perfect-freehand-LICENSE-MIT.txt](assets/licenses/perfect-freehand-LICENSE-MIT.txt).
- **rough.js** (MIT, Copyright (c) 2019 Preet Shihn): hand-drawn hatch and sketch primitives.
  Full MIT notice in [assets/licenses/rough-js-LICENSE-MIT.txt](assets/licenses/rough-js-LICENSE-MIT.txt).
- **OpenCV** (Apache-2.0, Copyright (c) the OpenCV authors, https://github.com/opencv/opencv): the
  patch search of `modules/video/src/dis_flow.cpp`, rewritten in Rust and changed in
  `crates/kino-platform/src/patch_flow.rs`. License text: `assets/voice/Apache-2.0.txt`.
- **MMDetection** (Apache-2.0, Copyright 2018-2023 OpenMMLab, https://github.com/open-mmlab/mmdetection):
  how the RTMDet-Ins head turns its numbers into shapes, rewritten in Rust and changed in
  `crates/kino-agent/src/drawn_finder.rs`. License text: `assets/voice/Apache-2.0.txt`.

## Fonts

All bundled and built-in catalog fonts are licensed under the **SIL Open Font License 1.1
(OFL-1.1)**:

- **IBM Plex Sans Condensed** (SIL OFL-1.1, Copyright 2017 IBM Corp. with Reserved Font Name
  "Plex"): interface typeface of the native app, unchanged files; full license text in
  `crates/kino-ui/fonts/IBMPlexSansCondensed-OFL.txt`.
- **Plus Jakarta Sans** (SIL OFL-1.1, Copyright 2020 The Plus Jakarta Sans Project Authors): render
  test font; full license text in `crates/kino-ui/fonts/PlusJakartaSans-OFL.txt`.
- **DM Mono** (SIL OFL-1.1): render test font; full license text in
  `crates/kino-ui/fonts/DMMono-OFL.txt`.
- **JetBrains Mono** (SIL OFL-1.1): bundled code typeface; full license text in
  `crates/kino-ui/fonts/JetBrainsMono-OFL.txt`.
- **Inter**, **Montserrat**, and **Noto Serif** (SIL OFL-1.1): bundled project fonts; full license
  texts in [assets/fonts/README.md](assets/fonts/README.md), `assets/fonts/OFL.txt`,
  `assets/fonts/Montserrat-OFL.txt`, and `assets/fonts/NotoSerif-OFL.txt`.
- **Unbounded** (SIL OFL-1.1, Copyright 2022 The Unbounded Project Authors): display lettering used
  in the stage wordmark SVGs (`crates/kino-ui/assets/stage-wordmarks/*.svg`); full license text in
  [assets/licenses/Unbounded-OFL.txt](assets/licenses/Unbounded-OFL.txt).
- **Bodoni Moda** (SIL OFL-1.1, Copyright 2020 The Bodoni Moda Project Authors): editorial serif
  display lettering used in the stage wordmark SVGs (`crates/kino-ui/assets/stage-wordmarks/*.svg`);
  full license text in [assets/licenses/BodoniModa-OFL.txt](assets/licenses/BodoniModa-OFL.txt).
- **Open-foundry catalog** (Velvetyne, Collletttivo, and independent SIL OFL-1.1 designers,
  downloaded on demand from pinned commits with SHA-256 verification): full OFL-1.1 texts and
  attributions in `assets/foundry-fonts.json`.

## Speech, Audio, and Vision Models (Downloaded on First Use)

- **whisper.cpp** (MIT) and OpenAI Whisper weights (MIT): optional local speech transcription.
- **DPDFNet** by Ceva (Apache-2.0) and **sherpa-onnx** by k2-fsa (Apache-2.0): see
  [assets/voice/README.md](assets/voice/README.md) and `assets/voice/Apache-2.0.txt`.
- **ONNX Runtime** by Microsoft (MIT, version 1.31.1, from its GitHub release; inside the Mac app,
  with its license and the notices of its own parts in `licenses/onnxruntime-notices.txt`) and
  **RNNoise** (BSD-3-Clause): see [assets/voice/README.md](assets/voice/README.md).
- **LAION-CLAP** (`clap-htsat-unfused`, weights Apache-2.0, original code CC0) and **SigLIP**
  (`google/siglip-base-patch16-224`, weights Apache-2.0): optional local embeddings (see
  [docs/bundled-tools.md](docs/bundled-tools.md)).
- **AnimeInstanceSegmentation** by dreMaz (MIT,
  https://huggingface.co/dreMaz/AnimeInstanceSegmentation) and **anime-segmentation** by SkyTNT
  (Apache-2.0, https://github.com/SkyTNT/anime-segmentation), which its second model starts from:
  the two models that cut out drawn characters, converted to Core ML by kino. Full MIT notice in
  [assets/licenses/anime-instance-segmentation-LICENSE-MIT.txt](assets/licenses/anime-instance-segmentation-LICENSE-MIT.txt).
- **SCNet** by starrytong (MIT, https://github.com/starrytong/SCNet) with weights by ZFTurbo (MIT,
  https://github.com/ZFTurbo/Music-Source-Separation-Training): splits a song into its parts,
  converted to Core ML by kino (see [docs/bundled-tools.md](docs/bundled-tools.md)). Full MIT notices
  in [assets/licenses/scnet-LICENSE-MIT.txt](assets/licenses/scnet-LICENSE-MIT.txt).

## Sound Library, Artwork, and Test Fixtures

- **Built-in sound library** (`assets/sound-library.json`, downloaded on first use with SHA-256
  checks): CC0 1.0 sound effects (Kenney, OpenGameArt, BigSoundBank) and CC BY 4.0 music by Kevin
  MacLeod (`incompetech.com`).
- **LobeHub Icons** (`@lobehub/icons-static-svg` 1.107.0, MIT, Copyright (c) 2023 LobeHub,
  https://github.com/lobehub/lobe-icons): agent connection icons in
  `crates/kino-ui/assets/agents/*.svg`. The depicted logos are trademarks of their respective owners
  (Anthropic, OpenAI, Google, Anysphere) and are used nominatively only to identify the agent app
  each control connects to. Details: [CREDITS.md](crates/kino-ui/assets/agents/CREDITS.md).
- **Stage Themes** (`assets/stage-themes/`): original procedural kino artwork licensed under
  AGPL-3.0-only.
- **App icons** (`assets/app-icons/`, made by `scripts/app-icons.py`): original kino artwork over CC0
  1.0 photos of mannequins and a marble statue, from rawpixel
  ([3291757](https://www.rawpixel.com/image/3291757), [431911](https://www.rawpixel.com/image/431911),
  [6030372](https://www.rawpixel.com/image/6030372), [7976512](https://www.rawpixel.com/image/7976512))
  and Flickr ([7541224272](https://www.flickr.com/photos/29507259@N02/7541224272),
  [50671128451](https://www.flickr.com/photos/191273461@N04/50671128451)).
- **Studio tool clips** (`crates/kino-ui/assets/studio/`): made with kino from "Spring" (Blender
  Studio, CC BY 4.0, https://creativecommons.org/licenses/by/4.0/), "Sintel" (Copyright Blender
  Foundation, CC BY 3.0, https://creativecommons.org/licenses/by/3.0/) and a Rive animation
  (MIT). Details: [CREDITS.md](crates/kino-ui/assets/studio/CREDITS.md).
- **Test fixtures** (not shipped in the Mac app): Rive animation fixture (MIT,
  [assets/test-fixtures/rive/SOURCES.md](assets/test-fixtures/rive/SOURCES.md)) and Noto Sans Hebrew
  test font (SIL OFL-1.1,
  [assets/test-fixtures/fonts/noto-sans-hebrew-LICENSE.txt](assets/test-fixtures/fonts/noto-sans-hebrew-LICENSE.txt)) and a
  few Khmer letters of Battambang (`assets/test-fixtures/fonts/battambang-khmer-subset.ttf`,
  Copyright (c) 2013 Danh Hong, Apache-2.0, cut down from version 2.00).
