# Bundled macOS media tools

The macOS app can ship arm64 builds of FFmpeg, ffprobe, and Gifski without depending on a user's
Homebrew installation. The zero-Node shell builder (`scripts/build-macos-tools.sh`) uses pinned
upstream source archives from [macos-tools.json](../scripts/macos-tools.json), verifies every
archive with SHA-256, verifies FFmpeg's detached release signature against its pinned signing-key
fingerprint, and builds only under the ignored `.local/macos-tools/` directory. It does not install
packages or modify `HOME`.

From a macOS arm64 host with Xcode command-line tools (including `swiftc`), GPG, Rust/Cargo,
`python3`, and `make` available, inspect the no-network plan with:

```sh
bash scripts/build-macos-tools.sh
```

The build requires the explicit `--build` switch (`nice -n 10 bash scripts/build-macos-tools.sh
--build`). It caps parallel build jobs at two and writes the bundle to `.local/macos-tools/dist/`.
It pins `CC`, `CXX`, `AR`, `RANLIB`, and `NM` to the active Xcode toolchain and clears inherited
compiler, linker, Rust, and pkg-config flags before configuring sources. It targets macOS 13 or
later and builds `libvpx` in a private out-of-source directory. The script stops if the pinned
output already exists or the host target differs; inspect and remove only that generated output
before rebuilding.

Check an existing bundle without changing it with:

```sh
bash scripts/build-macos-tools.sh --verify
```

Verification checks the pinned manifest (schema 7), executable hashes and arm64 slices, system-only
dylib closure (`otool -L` / `otool -D`), required FFmpeg encoders/decoders, the macOS system zlib
dependency, and a sorted path-and-SHA-256 inventory for every file in the corresponding-source and
license trees. It compares exact paths and file contents, rejects symlinks that escape those trees,
and verifies the bundled rebuild script, config, and documentation match the current workspace. The
manifest records that the FFmpeg signature was verified during the build and binds that evidence to
the bundled key and signature hashes; `--verify` does not access a GPG keyring.

The build keeps FFmpeg's built-in demuxers, decoders, filters, and encoders while disabling
optional autodetected libraries. It explicitly enables zlib from the macOS SDK for PNG/APNG so the
only runtime zlib dependency is the system `libz.1.dylib`. It statically links x264, libvpx, and
Opus for VideoToolbox H.264 and x264 MP4 encoding, VP9 WebM encoding and alpha decoding, libopus
WebM audio, ProRes MOV, FFmpeg GIF/APNG, media probing, and video decoding. It enables GPL for x264
and enables zero nonfree components. Gifski is built from its pinned Cargo lockfile with only its
`binary` and `gifsicle` features.

The build and `--verify` both check the actual FFmpeg capability tables against these required names:

| Encoders | Decoders |
| --- | --- |
| `png`, `apng`, `gif`, `libx264`, `h264_videotoolbox`, `libvpx-vp9`, `libopus`, `aac`, `prores_ks` | `png`, `apng`, `gif`, `mjpeg`, `h264`, `hevc`, `vp8`, `vp9`, `libvpx-vp9`, `prores`, `aac`, `opus` |

The pinned source set is recorded in [macos-tools.json](../scripts/macos-tools.json):

| Source | Version | License | SHA-256 |
| --- | --- | --- | --- |
| [FFmpeg](https://ffmpeg.org/releases/ffmpeg-9.0.2.tar.xz) | 9.0.2 | GPL-2.0-or-later build | `8c3850283eb25fa026482078a04051e0be17347b09ef81a0849bec15a96e002e` |
| [x264](https://code.videolan.org/videolan/x264/-/archive/b35605ace3ddf7c1a5d67a2eb553f034aef41d55/x264-b35605ace3ddf7c1a5d67a2eb553f034aef41d55.tar.gz) | r3222, commit `b35605ace3ddf7c1a5d67a2eb553f034aef41d55` | GPL-2.0-or-later | `cd71a7515b0e9a012e1ac9b1f8415bebcaf6fc97d4db32286642ac4c0fbe24f9` |
| [libvpx](https://github.com/webmproject/libvpx/archive/refs/tags/v1.17.0.tar.gz) | 1.17.0 | BSD-3-Clause | `1020f184046187baa2985dbde38e0691f49c44088bca7a1842b0236c6081dc0a` |
| [Opus](https://ftp.osuosl.org/pub/xiph/releases/opus/opus-1.6.1.tar.gz) | 1.6.1 | BSD-3-Clause | `6ffcb593207be92584df15b32466ed64bbec99109f007c82205f0194572411a1` |
| [pkgconf](https://distfiles.ariadne.space/pkgconf/pkgconf-2.5.1.tar.xz) | 2.5.1, build-only | ISC, BSD-4-Clause, BSD-2-Clause, MIT | `cd05c9589b9f86ecf044c10a2269822bc9eb001eced2582cfffd658b0a50c243` |
| [Gifski](https://github.com/ImageOptim/gifski/archive/refs/tags/1.34.0.tar.gz) | 1.34.0 | AGPL-3.0-or-later | `c9711473615cb20d7754e8296621cdd95cc068cb04b640f391cd71f8787b692c` |

## Native macOS Swift helpers

All eight first-party Swift helpers live in `crates/kino-platform/swift/` and are compiled by both
`scripts/build-macos-tools.sh` and `scripts/package-macos-app.sh` (or on demand in a checkout when
`swiftc` is installed):

- **`kino-voice`** ([kino-voice.swift](../crates/kino-platform/swift/kino-voice.swift)): Apple
  `AUSoundIsolation` audio unit (macOS 13+) for the `apple` voice isolation engine.
- **`kino-cutout`** ([kino-cutout.swift](../crates/kino-platform/swift/kino-cutout.swift)): Apple
  Vision subject/person mask generation and object tracking (`cut_out`, `track`), and following
  what was pointed at with EdgeTAM (macOS 15+).
- **`kino-dock-tile`** ([kino-dock-tile.swift](../crates/kino-platform/swift/kino-dock-tile.swift)):
  Dock plug-in in `Contents/PlugIns` that shows the picked app icon while kino is closed.
- **`kino-measure`** ([kino-measure.swift](../crates/kino-platform/swift/kino-measure.swift)):
  Apple Vision optical flow, subject outlines, text recognition, feature prints, saliency, and sound classification.
- **`kino-frames`** ([kino-frames.swift](../crates/kino-platform/swift/kino-frames.swift)):
  VideoToolbox motion blur and frame interpolation (macOS 15.4+ on Apple silicon).
- **`kino-recorder`** ([kino-recorder.swift](../crates/kino-platform/swift/kino-recorder.swift)):
  ScreenCaptureKit screen recording without the pointer, logging pointer/click/key metadata.
  `watch` also puts a small live copy of the picture in shared memory (960 px, up to 30 fps).
- **`kino-browser`** ([kino-browser.swift](../crates/kino-platform/swift/kino-browser.swift)):
  A web page in a window behind all others, which kino clicks, types and scrolls in while
  `kino-recorder` films it (macOS 14+). It never uses the real pointer or keyboard.
- **`kino-apps`** ([kino-apps.swift](../crates/kino-platform/swift/kino-apps.swift)):
  Opens another Mac app behind the person's windows and clicks, types and scrolls in it while
  `kino-recorder` films it (macOS 14+). It needs the Accessibility permission of kino.
- **`kino-script-host`** ([kino-script-host.swift](../crates/kino-platform/swift/kino-script-host.swift)):
  Sandboxed `WKWebView` frame renderer for script, Three.js 3D, and Rive layers (macOS 14+).

`scripts/package-macos-app.sh` places helpers in `Contents/Helpers/` (with compatibility links in
`Contents/Resources/bin/`), copies licenses (`assets/licenses/` plus built tool licenses) and
corresponding sources into `Contents/Resources/`, verifies system-only dylibs via `otool -L` /
`otool -D`, and deep-signs the bundle.

## Local ONNX embeddings (optional, downloaded on first use)

`crates/kino-ml` runs optional local ONNX models through the `ort` Rust crate, which loads
`libonnxruntime.dylib` 1.31 or newer from `KINO_ORT_DYLIB_PATH`, `Contents/Frameworks` inside
`kino.app`, `<data>/models/onnxruntime-1.31.1`, or Homebrew. Microsoft's ONNX Runtime 1.31.1 (MIT) is
pinned by size and SHA-256 (`crates/kino-ml/src/onnx.rs`).

- **`kino.app` carries it.** `scripts/package-macos-app.sh` fetches it once
  (`scripts/fetch-onnx-runtime.sh`), puts it into `Contents/Frameworks` and signs it. macOS lets a
  signed app open only libraries signed with it, so a fetched or Homebrew copy does not open there.
  `scripts/release-macos-app.sh` stops when the finished app cannot open its own.
- **A build from source** on an Apple silicon Mac fetches it (37 MB) into the data folder with the
  first feature that needs it, and hashes it again before it is loaded.

`kino doctor` says whether it opens ("Local AI"). Microsoft makes no Intel Mac build of this version.
`KINO_NO_OUTSIDE=1` stops every download a running kino makes here.

People add and remove these models as **mods** in Settings > Mods, agents with
`project {action:"mods"}`. A removed one stays away until it is installed again. The list is
`MODELS` in `crates/kino-agent/src/mods.rs`; a new model of `local_models.rs` belongs in it.

- **LAION-CLAP** (`clap-htsat-unfused`, weights Apache-2.0, original code CC0) from
  `Xenova/clap-htsat-unfused` in `<data>/models/hf`. The audio half (34 MB), which names what a made
  sound is like, is downloaded by the first `make_sound`; the text half, which ranks sounds by words,
  is put there by hand. Set `KINO_MUSIC_DOWNLOAD=0` to skip downloading. After a change to
  `SOUND_LABELS`, `crates/kino-ml/examples/sound_label_vectors.rs` makes
  `assets/sound-label-vectors.json` again.
- **SigLIP** (`google/siglip-base-patch16-224`, weights Apache-2.0) from
  `Xenova/siglip-base-patch16-224`, downloaded once on first use into `<data>/models/hf` for
  reference look embeddings. Set `KINO_LOOK_DOWNLOAD=0` to skip downloading.
- **LaMa** (`advimman/lama`, weights Apache-2.0) from `Carve/LaMa-ONNX` (208 MB), downloaded once on
  first use into `<data>/models/hf` to paint what no frame shows behind a subject
  (`cut_out {output:"background"}`). Set `KINO_PAINT_DOWNLOAD=0` to skip downloading.
- **SCNet** large (code by starrytong, MIT; weights `SCNet XL IHF` by ZFTurbo, who confirmed MIT for
  them in issues 245 and 254 of `ZFTurbo/Music-Source-Separation-Training`), converted to Core ML by
  kino (110 MB, release `song-parts-1`), downloaded once on first use into
  `<data>/models/kino/song-parts` to split a song into drums, bass, vocals and the rest (`stemMix`,
  `detect_beats {part}`, lip sync to a song). `kino-cutout --run` runs it on the Mac's graphics chip;
  other computers split the rough way. It was trained on MUSDB18-HQ, a set of songs for research;
  whether that limits commercial use is an open question there. Set `KINO_STEMS_DOWNLOAD=0` to skip
  downloading.
- **EdgeTAM** (`facebookresearch/EdgeTAM`, Apache-2.0) from the community's Core ML build
  `AhmadYarAI/EdgeTAM-CoreML-Video` (Apache-2.0, 55 MB), downloaded once on first use into
  `<data>/models/edgetam` to follow what `cut_out {points}` points at. It is the mod
  "Point at anything" (`point`). Set `KINO_FOLLOW_DOWNLOAD=0` to skip downloading.
