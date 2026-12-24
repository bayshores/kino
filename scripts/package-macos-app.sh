#!/usr/bin/env bash
set -euo pipefail

# Assemble and sign the macOS kino.app bundle from the native Rust kino-app binary.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

PROFILE="release"
OUT_PATH="${REPO_ROOT}/target/bundle/kino.app"
SKIP_BUILD=0
SKIP_SCRIPT_HOST=0
BUNDLE_FFMPEG=0
SYMLINK_FFMPEG=0
SIGN_IDENTITY="auto"
VERSION_OVERRIDE=""

usage() {
  cat <<'EOF'
Usage: package-macos-app.sh [options]

Options:
  --profile debug|release   Cargo build profile (default: release)
  --out <path>              Output .app bundle path (default: target/bundle/kino.app)
  --skip-build              Reuse existing target/<profile>/kino-app without running cargo
  --skip-script-host        Skip building or bundling Helpers/kino-script-host
  --bundle-ffmpeg           Copy static ffmpeg, ffprobe, and gifski into Contents/Helpers/ (checks otool -L)
  --symlink-ffmpeg          Dev-only: symlink ffmpeg, ffprobe, and gifski (skips strict external-link guarantee)
  --sign <identity>         Codesign identity: auto (default, steady local cert), "-", or cert name
  --version <ver>           Override CFBundleShortVersionString and CFBundleVersion
  -h, --help                Show this help text
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --profile)
      [[ $# -ge 2 ]] || { echo "error: --profile requires a value" >&2; exit 2; }
      PROFILE="$2"
      shift 2
      ;;
    --profile=*)
      PROFILE="${1#*=}"
      shift
      ;;
    --out)
      [[ $# -ge 2 ]] || { echo "error: --out requires a path" >&2; exit 2; }
      OUT_PATH="$2"
      shift 2
      ;;
    --out=*)
      OUT_PATH="${1#*=}"
      shift
      ;;
    --skip-build)
      SKIP_BUILD=1
      shift
      ;;
    --skip-script-host)
      SKIP_SCRIPT_HOST=1
      shift
      ;;
    --bundle-ffmpeg)
      BUNDLE_FFMPEG=1
      shift
      ;;
    --symlink-ffmpeg)
      BUNDLE_FFMPEG=1
      SYMLINK_FFMPEG=1
      shift
      ;;
    --sign)
      [[ $# -ge 2 ]] || { echo "error: --sign requires an identity" >&2; exit 2; }
      SIGN_IDENTITY="$2"
      shift 2
      ;;
    --sign=*)
      SIGN_IDENTITY="${1#*=}"
      shift
      ;;
    --version)
      [[ $# -ge 2 ]] || { echo "error: --version requires a value" >&2; exit 2; }
      VERSION_OVERRIDE="$2"
      shift 2
      ;;
    --version=*)
      VERSION_OVERRIDE="${1#*=}"
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "error: unknown option: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

case "${PROFILE}" in
  debug|release) ;;
  *)
    echo "error: --profile must be 'debug' or 'release' (got '${PROFILE}')" >&2
    exit 2
    ;;
esac

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "error: package-macos-app.sh must run on macOS" >&2
  exit 1
fi

PLIST_SRC="${REPO_ROOT}/packaging/Info.plist"
ENTITLEMENTS_SRC="${REPO_ROOT}/packaging/entitlements.plist"
MCPB_SRC="${REPO_ROOT}/packaging/mcpb-manifest.json"
NOTICES_SRC="${REPO_ROOT}/THIRD_PARTY_NOTICES.md"
ICON_SRC="${REPO_ROOT}/assets/kino-icon.icns"
FONTS_SRC="${REPO_ROOT}/assets/fonts"
UI_FONTS_SRC="${REPO_ROOT}/crates/kino-ui/fonts"
THEMES_SRC="${REPO_ROOT}/assets/stage-themes"
SKILLS_SRC="${REPO_ROOT}/skills"
SCRIPT_HOST_SRC="${REPO_ROOT}/crates/kino-platform/swift/kino-script-host.swift"

for required in "${PLIST_SRC}" "${NOTICES_SRC}" "${ICON_SRC}" "${SKILLS_SRC}/kino/SKILL.md" "${SKILLS_SRC}/launch-video/SKILL.md"; do
  if [[ ! -f "${required}" ]]; then
    echo "error: required file not found: ${required}" >&2
    exit 1
  fi
done

if [[ "${SKIP_BUILD}" -eq 0 ]]; then
  echo "==> Building kino-app (${PROFILE})..."
  if [[ "${PROFILE}" == "release" ]]; then
    cargo build --manifest-path "${REPO_ROOT}/Cargo.toml" -p kino-app --release
  else
    cargo build --manifest-path "${REPO_ROOT}/Cargo.toml" -p kino-app
  fi
fi

APP_BIN="${REPO_ROOT}/target/${PROFILE}/kino-app"
if [[ ! -x "${APP_BIN}" ]]; then
  echo "error: kino-app binary not found or not executable: ${APP_BIN}" >&2
  echo "hint: omit --skip-build or run 'cargo build -p kino-app$([[ "${PROFILE}" == "release" ]] && echo " --release")' first" >&2
  exit 1
fi

# Resolve bundle version from --version or the workspace Cargo.toml.
if [[ -n "${VERSION_OVERRIDE}" ]]; then
  BUNDLE_VERSION="${VERSION_OVERRIDE}"
else
  BUNDLE_VERSION="$(awk -F'"' '/^version[[:space:]]*=[[:space:]]*"/ { print $2; exit }' "${REPO_ROOT}/Cargo.toml")"
  BUNDLE_VERSION="${BUNDLE_VERSION:-0.0.0}"
fi

CONTENTS_DIR="${OUT_PATH}/Contents"
MACOS_DIR="${CONTENTS_DIR}/MacOS"
RESOURCES_DIR="${CONTENTS_DIR}/Resources"
HELPERS_DIR="${CONTENTS_DIR}/Helpers"
RES_BIN_DIR="${RESOURCES_DIR}/bin"

echo "==> Assembling ${OUT_PATH} (version ${BUNDLE_VERSION}, profile ${PROFILE})..."
rm -rf "${OUT_PATH}"
mkdir -p "${MACOS_DIR}" "${RESOURCES_DIR}" "${HELPERS_DIR}" "${RES_BIN_DIR}"

# 1. Info.plist and PkgInfo
cp "${PLIST_SRC}" "${CONTENTS_DIR}/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString ${BUNDLE_VERSION}" "${CONTENTS_DIR}/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion ${BUNDLE_VERSION}" "${CONTENTS_DIR}/Info.plist"
plutil -lint "${CONTENTS_DIR}/Info.plist" >/dev/null
printf 'APPL????' > "${CONTENTS_DIR}/PkgInfo"

# 2. Main unified binary
cp "${APP_BIN}" "${MACOS_DIR}/kino"
chmod 755 "${MACOS_DIR}/kino"

# 3. Resources: icon, fonts, stage themes, legal notices, licenses, MCPB manifest
cp "${ICON_SRC}" "${RESOURCES_DIR}/kino-icon.icns"
# The PNG the Claude Desktop extension carries (Settings, Agents, Claude Desktop, Extension).
cp "${REPO_ROOT}/assets/kino-icon.png" "${RESOURCES_DIR}/kino-icon.png"
# The icons to pick from in Settings, App icon.
mkdir -p "${RESOURCES_DIR}/app-icons"
cp "${REPO_ROOT}"/assets/app-icons/*.webp "${RESOURCES_DIR}/app-icons/"

if [[ -d "${FONTS_SRC}" ]]; then
  mkdir -p "${RESOURCES_DIR}/fonts"
  cp -R "${FONTS_SRC}/." "${RESOURCES_DIR}/fonts/"
  if [[ -f "${RESOURCES_DIR}/fonts/README.md" ]]; then
    mv "${RESOURCES_DIR}/fonts/README.md" "${RESOURCES_DIR}/fonts/assets-fonts-README.md"
  fi
fi
if [[ -d "${UI_FONTS_SRC}" ]]; then
  mkdir -p "${RESOURCES_DIR}/fonts"
  cp -R "${UI_FONTS_SRC}/." "${RESOURCES_DIR}/fonts/"
  if [[ -f "${RESOURCES_DIR}/fonts/README.md" ]]; then
    mv "${RESOURCES_DIR}/fonts/README.md" "${RESOURCES_DIR}/fonts/ui-fonts-README.md"
  fi
fi

if [[ -d "${THEMES_SRC}" ]]; then
  mkdir -p "${RESOURCES_DIR}/stage-themes"
  cp -R "${THEMES_SRC}/." "${RESOURCES_DIR}/stage-themes/"
fi

# The catalogs library and place_sounds read (kino_platform::discover_asset, AssetCatalogs): the
# sound library (each sound downloads on first use), fonts, moves and the label and lane vectors.
for catalog in sound-library.json foundry-fonts.json hero-prompt-vectors.json sound-label-vectors.json move-bank.json music-lane-vectors.json; do
  cp "${REPO_ROOT}/assets/${catalog}" "${RESOURCES_DIR}/${catalog}"
done

# The instructions kino copies into each agent's skill folder (Settings > Agents, kino setup)
mkdir -p "${RESOURCES_DIR}/skills"
cp -R "${SKILLS_SRC}/kino" "${SKILLS_SRC}/launch-video" "${RESOURCES_DIR}/skills/"

cp "${NOTICES_SRC}" "${RESOURCES_DIR}/THIRD_PARTY_NOTICES.md"

mkdir -p "${RESOURCES_DIR}/licenses"
[[ -f "${REPO_ROOT}/LICENSE" ]] && cp "${REPO_ROOT}/LICENSE" "${RESOURCES_DIR}/licenses/LICENSE"
cp "${NOTICES_SRC}" "${RESOURCES_DIR}/licenses/THIRD_PARTY_NOTICES.md"
[[ -f "${REPO_ROOT}/crates/kino-ui/assets/agents/CREDITS.md" ]] && cp "${REPO_ROOT}/crates/kino-ui/assets/agents/CREDITS.md" "${RESOURCES_DIR}/licenses/agents-CREDITS.md"
[[ -f "${REPO_ROOT}/crates/kino-ui/assets/studio/CREDITS.md" ]] && cp "${REPO_ROOT}/crates/kino-ui/assets/studio/CREDITS.md" "${RESOURCES_DIR}/licenses/studio-CREDITS.md"
for voice_license in "${REPO_ROOT}/assets/voice"/*.txt; do
  if [[ -f "${voice_license}" ]]; then
    cp "${voice_license}" "${RESOURCES_DIR}/licenses/"
  fi
done
if [[ -d "${REPO_ROOT}/assets/licenses" ]]; then
  mkdir -p "${RESOURCES_DIR}/licenses/app"
  cp -R "${REPO_ROOT}/assets/licenses/." "${RESOURCES_DIR}/licenses/app/"
fi

if [[ -f "${MCPB_SRC}" ]]; then
  cp "${MCPB_SRC}" "${RESOURCES_DIR}/mcpb-manifest.json"
fi

# 4. Helpers: kino-script-host (use fresh prebuilt if newer than source, otherwise compile via swiftc)
HOST_ARCH="$(uname -m)"
SWIFT_OPT="-O"
[[ "${PROFILE}" == "debug" ]] && SWIFT_OPT="-Onone"

if [[ "${SKIP_SCRIPT_HOST}" -eq 0 ]]; then
  SCRIPT_HOST_DST="${HELPERS_DIR}/kino-script-host"
  PREBUILT_SCRIPT_HOST=""
  for candidate in \
    "${REPO_ROOT}/target/${PROFILE}/kino-script-host" \
    "${REPO_ROOT}/.local/macos-tools/helpers/kino-script-host" \
    "${REPO_ROOT}/.local/macos-tools/dist/bin/kino-script-host"; do
    if [[ -x "${candidate}" ]] && [[ ! -f "${SCRIPT_HOST_SRC}" || "${candidate}" -nt "${SCRIPT_HOST_SRC}" ]]; then
      PREBUILT_SCRIPT_HOST="${candidate}"
      break
    fi
  done

  if [[ -n "${PREBUILT_SCRIPT_HOST}" ]]; then
    echo "==> Copying prebuilt kino-script-host from ${PREBUILT_SCRIPT_HOST}"
    cp "${PREBUILT_SCRIPT_HOST}" "${SCRIPT_HOST_DST}"
    chmod 755 "${SCRIPT_HOST_DST}"
  elif [[ -f "${SCRIPT_HOST_SRC}" ]] && command -v xcrun >/dev/null 2>&1 && xcrun --find swiftc >/dev/null 2>&1; then
    echo "==> Compiling kino-script-host (${HOST_ARCH}-apple-macos14.0, ${SWIFT_OPT})..."
    xcrun swiftc "${SWIFT_OPT}" \
      -target "${HOST_ARCH}-apple-macos14.0" \
      -framework AppKit \
      -framework WebKit \
      -framework CoreGraphics \
      -framework Foundation \
      -o "${SCRIPT_HOST_DST}" \
      "${SCRIPT_HOST_SRC}"
    chmod 755 "${SCRIPT_HOST_DST}"
  else
    echo "warning: kino-script-host not prebuilt and swiftc unavailable; skipping" >&2
  fi

  if [[ -x "${SCRIPT_HOST_DST}" ]]; then
    ln -sf "../../Helpers/kino-script-host" "${RES_BIN_DIR}/kino-script-host"
  fi

  # The libraries a script layer may import (three.js, its model loader, rive.js), with their
  # licenses. Canvas2D scripts run without them; 3D and Rive layers need them.
  SCRIPT_LIBS_SRC="${REPO_ROOT}/.local/script-libraries"
  if [[ -x "${SCRIPT_DIR}/fetch-script-libraries.sh" ]]; then
    if ! bash "${SCRIPT_DIR}/fetch-script-libraries.sh" --check --out "${SCRIPT_LIBS_SRC}" >/dev/null 2>&1; then
      echo "==> Fetching verified script libraries into ${SCRIPT_LIBS_SRC}..."
      bash "${SCRIPT_DIR}/fetch-script-libraries.sh" --out "${SCRIPT_LIBS_SRC}" || true
    fi
  fi
  if [[ -x "${SCRIPT_DIR}/fetch-script-libraries.sh" ]] && bash "${SCRIPT_DIR}/fetch-script-libraries.sh" --check --out "${SCRIPT_LIBS_SRC}" >/dev/null 2>&1; then
    rm -rf "${RESOURCES_DIR}/script-libraries"
    cp -R "${SCRIPT_LIBS_SRC}" "${RESOURCES_DIR}/script-libraries"
  elif [[ -f "${REPO_ROOT}/dist/script-libraries/three.js" ]]; then
    rm -rf "${RESOURCES_DIR}/script-libraries"
    cp -R "${REPO_ROOT}/dist/script-libraries" "${RESOURCES_DIR}/script-libraries"
  else
    echo "warning: .local/script-libraries missing or unverified (run scripts/fetch-script-libraries.sh); 3D and Rive script layers will not draw" >&2
  fi
fi

# Bundle the other macOS Swift helpers: reuse prebuilt only if newer than Swift source, else compile via swiftc
for helper in kino-recorder kino-cutout kino-measure kino-frames kino-voice kino-browser kino-apps; do
  HELPER_MIN_OS="13.0"
  [[ "${helper}" == "kino-browser" || "${helper}" == "kino-apps" ]] && HELPER_MIN_OS="14.0"
  HELPER_SRC="${REPO_ROOT}/crates/kino-platform/swift/${helper}.swift"
  HELPER_DST="${HELPERS_DIR}/${helper}"
  PREBUILT_HELPER=""
  for candidate in \
    "${REPO_ROOT}/.local/macos-tools/helpers/${helper}" \
    "${REPO_ROOT}/.local/macos-tools/dist/bin/${helper}"; do
    if [[ -x "${candidate}" ]] && [[ ! -f "${HELPER_SRC}" || "${candidate}" -nt "${HELPER_SRC}" ]]; then
      PREBUILT_HELPER="${candidate}"
      break
    fi
  done

  if [[ -n "${PREBUILT_HELPER}" ]]; then
    echo "==> Copying prebuilt ${helper} from ${PREBUILT_HELPER}"
    cp "${PREBUILT_HELPER}" "${HELPER_DST}"
    chmod 755 "${HELPER_DST}"
  elif [[ -f "${HELPER_SRC}" ]] && command -v xcrun >/dev/null 2>&1 && xcrun --find swiftc >/dev/null 2>&1; then
    echo "==> Compiling ${helper} (${HOST_ARCH}-apple-macos${HELPER_MIN_OS}, ${SWIFT_OPT})..."
    xcrun swiftc "${SWIFT_OPT}" \
      -target "${HOST_ARCH}-apple-macos${HELPER_MIN_OS}" \
      -o "${HELPER_DST}" \
      "${HELPER_SRC}"
    chmod 755 "${HELPER_DST}"
  else
    echo "warning: ${helper} not prebuilt and swiftc unavailable; skipping" >&2
  fi

  if [[ -x "${HELPER_DST}" ]]; then
    ln -sf "../../Helpers/${helper}" "${RES_BIN_DIR}/${helper}"
  fi
done

# The Dock plug-in that keeps the picked app icon in the Dock while kino is closed.
if command -v xcrun >/dev/null 2>&1 && xcrun --find swiftc >/dev/null 2>&1; then
  DOCK_PLUGIN="${CONTENTS_DIR}/PlugIns/kino-dock-tile.docktileplugin"
  DOCK_PLIST="${DOCK_PLUGIN}/Contents/Info.plist"
  mkdir -p "${DOCK_PLUGIN}/Contents/MacOS"
  echo "==> Compiling kino-dock-tile (${HOST_ARCH}-apple-macos14.0, ${SWIFT_OPT})..."
  xcrun swiftc "${SWIFT_OPT}" \
    -target "${HOST_ARCH}-apple-macos14.0" \
    -parse-as-library -emit-library -Xlinker -bundle -module-name KinoDockTilePlugIn \
    -o "${DOCK_PLUGIN}/Contents/MacOS/kino-dock-tile" \
    "${REPO_ROOT}/crates/kino-platform/swift/kino-dock-tile.swift"
  APP_ID="$(/usr/libexec/PlistBuddy -c "Print :CFBundleIdentifier" "${CONTENTS_DIR}/Info.plist")"
  plutil -create xml1 "${DOCK_PLIST}"
  plutil -insert CFBundleIdentifier -string "${APP_ID}.dock-tile" "${DOCK_PLIST}"
  plutil -insert CFBundleExecutable -string "kino-dock-tile" "${DOCK_PLIST}"
  plutil -insert CFBundleName -string "kino-dock-tile" "${DOCK_PLIST}"
  plutil -insert CFBundlePackageType -string "BNDL" "${DOCK_PLIST}"
  plutil -insert CFBundleShortVersionString -string "${BUNDLE_VERSION}" "${DOCK_PLIST}"
  plutil -insert CFBundleVersion -string "${BUNDLE_VERSION}" "${DOCK_PLIST}"
  plutil -insert NSPrincipalClass -string "KinoDockTile" "${DOCK_PLIST}"
else
  echo "warning: swiftc unavailable; the picked app icon will not show while kino is closed" >&2
fi

# 5. Optional FFmpeg, FFprobe, and Gifski bundling (--bundle-ffmpeg) + ONNX Runtime dylib
verify_system_only_dylibs() {
  local bin_path="$1"
  local label="$2"
  local self_id=""
  self_id="$(xcrun otool -D "${bin_path}" 2>/dev/null | sed -n '2p' | awk '{ print $1 }' || true)"
  local bad_deps=""
  while IFS= read -r dep; do
    [[ -z "${dep}" ]] && continue
    if [[ -n "${self_id}" && "${dep}" == "${self_id}" ]]; then
      continue
    fi
    case "${dep}" in
      /usr/lib/*|/System/Library/*|/System/Cryptexes/App/usr/lib/*|/System/Volumes/Preboot/Cryptexes/OS/usr/lib/*)
        ;;
      *)
        bad_deps+="${dep}"$'\n'
        ;;
    esac
  done < <(xcrun otool -L "${bin_path}" | tail -n +2 | awk '{ print $1 }')

  if [[ -n "${bad_deps}" ]]; then
    echo "error: ${label} (${bin_path}) links against non-system dylibs:" >&2
    printf '%s' "${bad_deps}" >&2
    echo "hint: build static macOS media tools with 'scripts/build-macos-tools.sh --build' (or use --symlink-ffmpeg for local dev only)" >&2
    exit 1
  fi
}

find_media_tool() {
  local tool="$1"
  for candidate in \
    "${REPO_ROOT}/.local/macos-tools/dist/bin/${tool}" \
    "$(command -v "${tool}" 2>/dev/null || true)" \
    "/opt/homebrew/bin/${tool}" \
    "/usr/local/bin/${tool}"; do
    if [[ -n "${candidate}" && -x "${candidate}" ]]; then
      printf '%s\n' "${candidate}"
      return 0
    fi
  done
  return 1
}

if [[ "${BUNDLE_FFMPEG}" -eq 1 ]]; then
  for tool in ffmpeg ffprobe; do
    if TOOL_PATH="$(find_media_tool "${tool}")"; then
      if [[ "${SYMLINK_FFMPEG}" -eq 1 ]]; then
        ln -sf "${TOOL_PATH}" "${HELPERS_DIR}/${tool}"
      else
        verify_system_only_dylibs "${TOOL_PATH}" "${tool}"
        cp "${TOOL_PATH}" "${HELPERS_DIR}/${tool}"
        chmod 755 "${HELPERS_DIR}/${tool}"
      fi
      ln -sf "../../Helpers/${tool}" "${RES_BIN_DIR}/${tool}"
    else
      echo "error: --bundle-ffmpeg requested but '${tool}' was not found" >&2
      exit 1
    fi
  done

  if GIFSKI_PATH="$(find_media_tool gifski)"; then
    if [[ "${SYMLINK_FFMPEG}" -eq 1 ]]; then
      ln -sf "${GIFSKI_PATH}" "${HELPERS_DIR}/gifski"
    else
      verify_system_only_dylibs "${GIFSKI_PATH}" "gifski"
      cp "${GIFSKI_PATH}" "${HELPERS_DIR}/gifski"
      chmod 755 "${HELPERS_DIR}/gifski"
    fi
    ln -sf "../../Helpers/gifski" "${RES_BIN_DIR}/gifski"
  else
    echo "warning: gifski not found; GIF export will fall back to FFmpeg" >&2
  fi

  if [[ "${SYMLINK_FFMPEG}" -eq 0 ]]; then
    if [[ -d "${REPO_ROOT}/.local/macos-tools/dist/licenses" ]]; then
      cp -R "${REPO_ROOT}/.local/macos-tools/dist/licenses/." "${RESOURCES_DIR}/licenses/"
    fi
    if [[ -d "${REPO_ROOT}/.local/macos-tools/dist/sources" ]]; then
      mkdir -p "${RESOURCES_DIR}/sources"
      cp -R "${REPO_ROOT}/.local/macos-tools/dist/sources/." "${RESOURCES_DIR}/sources/"
    fi
  fi
fi

# The library that runs the local AI models (Contents/Frameworks/libonnxruntime.dylib): the pinned one,
# or the one at KINO_ORT_DYLIB_PATH. Microsoft makes none for Intel Macs.
ORT_DYLIB_SRC="${KINO_ORT_DYLIB_PATH:-}"
if [[ -z "${ORT_DYLIB_SRC}" && "$(uname -m)" == "arm64" ]]; then
  ORT_FOLDER="$(bash "${SCRIPT_DIR}/fetch-onnx-runtime.sh")"
  ORT_DYLIB_SRC="${ORT_FOLDER}/libonnxruntime.dylib"
  cp "${ORT_FOLDER}/NOTICES.txt" "${RESOURCES_DIR}/licenses/onnxruntime-notices.txt"
fi
if [[ -n "${ORT_DYLIB_SRC}" ]]; then
  verify_system_only_dylibs "${ORT_DYLIB_SRC}" "libonnxruntime.dylib"
  echo "==> Bundling libonnxruntime.dylib from ${ORT_DYLIB_SRC}"
  mkdir -p "${CONTENTS_DIR}/Frameworks"
  cp "${ORT_DYLIB_SRC}" "${CONTENTS_DIR}/Frameworks/libonnxruntime.dylib"
  chmod 755 "${CONTENTS_DIR}/Frameworks/libonnxruntime.dylib"
fi

# 6. Code signing (sign nested Mach-O helpers and Frameworks first, then deep-sign the .app bundle)
resolve_sign_identity() {
  if [[ "${SIGN_IDENTITY}" != "auto" ]]; then
    printf '%s\n' "${SIGN_IDENTITY}"
    return 0
  fi
  if [[ -n "${KINO_SIGN_IDENTITY:-}" ]]; then
    printf '%s\n' "${KINO_SIGN_IDENTITY}"
    return 0
  fi
  if command -v security >/dev/null 2>&1; then
    local identities=""
    identities="$(security find-identity -v -p codesigning 2>/dev/null || true)"
    local picked=""
    for pattern in '"Developer ID Application:' '"Apple Development:' '"kino local dev"'; do
      picked="$(printf '%s\n' "${identities}" | grep -F "${pattern}" | head -n 1 | sed -E 's/.*"([^"]+)".*/\1/' || true)"
      if [[ -n "${picked}" ]]; then
        printf '%s\n' "${picked}"
        return 0
      fi
    done
  fi
  printf '%s\n' "-"
}

RESOLVED_SIGN_IDENTITY="$(resolve_sign_identity)"
if [[ "${RESOLVED_SIGN_IDENTITY}" == "-" && "${SIGN_IDENTITY}" == "auto" ]]; then
  echo "note: no steady local signing certificate found; falling back to ad-hoc signing (-)."
  echo "      macOS may ask for permissions again after rebuilds. Run scripts/setup-local-signing.sh once to fix this."
fi

sign_item() {
  local target="$1"
  local deep_flag="${2:-}"
  local args=(--force)
  if [[ -n "${deep_flag}" ]]; then
    args+=(--deep)
  fi
  if [[ "${RESOLVED_SIGN_IDENTITY}" == "-" ]]; then
    codesign "${args[@]}" --sign - "${target}"
  elif [[ "${RESOLVED_SIGN_IDENTITY}" == "Developer ID Application:"* ]]; then
    codesign "${args[@]}" --options runtime --timestamp --entitlements "${ENTITLEMENTS_SRC}" --sign "${RESOLVED_SIGN_IDENTITY}" "${target}"
  else
    codesign "${args[@]}" --options runtime --entitlements "${ENTITLEMENTS_SRC}" --sign "${RESOLVED_SIGN_IDENTITY}" "${target}"
  fi
}

echo "==> Signing ${OUT_PATH} (identity: ${RESOLVED_SIGN_IDENTITY})..."
shopt -s nullglob
if [[ -d "${CONTENTS_DIR}/Frameworks" ]]; then
  for fw_file in "${CONTENTS_DIR}/Frameworks"/*.dylib; do
    if [[ -f "${fw_file}" && ! -L "${fw_file}" ]]; then
      sign_item "${fw_file}"
    fi
  done
fi
for helper_file in "${HELPERS_DIR}"/*; do
  if [[ -f "${helper_file}" && ! -L "${helper_file}" ]]; then
    sign_item "${helper_file}"
  fi
done
for plugin in "${CONTENTS_DIR}/PlugIns"/*; do
  sign_item "${plugin}"
done
shopt -u nullglob
sign_item "${OUT_PATH}" --deep

echo "==> Bundle ready: ${OUT_PATH}"
du -sh "${OUT_PATH}"
