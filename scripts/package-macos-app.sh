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
SIGN_IDENTITY="-"
VERSION_OVERRIDE=""

usage() {
  cat <<'EOF'
Usage: package-macos-app.sh [options]

Options:
  --profile debug|release   Cargo build profile (default: release)
  --out <path>              Output .app bundle path (default: target/bundle/kino.app)
  --skip-build              Reuse existing target/<profile>/kino-app without running cargo
  --skip-script-host        Skip building or bundling Helpers/kino-script-host
  --bundle-ffmpeg           Copy ffmpeg and ffprobe into Contents/Helpers/
  --symlink-ffmpeg          Dev-only: symlink ffmpeg and ffprobe (skips strict external-link guarantee)
  --sign <identity>         Codesign identity (default: "-" for ad-hoc signing)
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
SKILL_SRC="${REPO_ROOT}/skills/kino"
SCRIPT_HOST_SRC="${REPO_ROOT}/crates/kino-platform/swift/kino-script-host.swift"

for required in "${PLIST_SRC}" "${NOTICES_SRC}" "${ICON_SRC}" "${SKILL_SRC}/SKILL.md"; do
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

if [[ -d "${FONTS_SRC}" ]]; then
  mkdir -p "${RESOURCES_DIR}/fonts"
  cp -R "${FONTS_SRC}/." "${RESOURCES_DIR}/fonts/"
  cp -R "${UI_FONTS_SRC}/." "${RESOURCES_DIR}/fonts/"
fi

if [[ -d "${THEMES_SRC}" ]]; then
  mkdir -p "${RESOURCES_DIR}/stage-themes"
  cp -R "${THEMES_SRC}/." "${RESOURCES_DIR}/stage-themes/"
fi

# The catalogs library and place_sounds read (kino_platform::discover_asset, AssetCatalogs): the
# sound library (each sound downloads on first use), fonts, moves and the label and lane vectors.
for catalog in sound-library.json foundry-fonts.json hero-prompt-vectors.json sound-label-vectors.json move-bank.json; do
  cp "${REPO_ROOT}/assets/${catalog}" "${RESOURCES_DIR}/${catalog}"
done
cp "${REPO_ROOT}/backend/music-lane-vectors.json" "${RESOURCES_DIR}/music-lane-vectors.json"

# The instructions kino copies into each agent's skill folder (Settings > Agents, kino setup)
mkdir -p "${RESOURCES_DIR}/skills/kino"
cp -R "${SKILL_SRC}/." "${RESOURCES_DIR}/skills/kino/"

cp "${NOTICES_SRC}" "${RESOURCES_DIR}/THIRD_PARTY_NOTICES.md"

mkdir -p "${RESOURCES_DIR}/licenses"
[[ -f "${REPO_ROOT}/LICENSE" ]] && cp "${REPO_ROOT}/LICENSE" "${RESOURCES_DIR}/licenses/LICENSE"
cp "${NOTICES_SRC}" "${RESOURCES_DIR}/licenses/THIRD_PARTY_NOTICES.md"
if [[ -d "${REPO_ROOT}/backend/licenses" ]]; then
  mkdir -p "${RESOURCES_DIR}/licenses/app"
  cp -R "${REPO_ROOT}/backend/licenses/." "${RESOURCES_DIR}/licenses/app/"
fi

if [[ -f "${MCPB_SRC}" ]]; then
  cp "${MCPB_SRC}" "${RESOURCES_DIR}/mcpb-manifest.json"
fi

# 4. Helpers: kino-script-host (use prebuilt if present, otherwise compile via swiftc)
if [[ "${SKIP_SCRIPT_HOST}" -eq 0 ]]; then
  SCRIPT_HOST_DST="${HELPERS_DIR}/kino-script-host"
  PREBUILT_SCRIPT_HOST=""
  for candidate in \
    "${REPO_ROOT}/target/${PROFILE}/kino-script-host" \
    "${REPO_ROOT}/.local/macos-tools/helpers/kino-script-host" \
    "${REPO_ROOT}/.local/macos-tools/dist/bin/kino-script-host"; do
    if [[ -x "${candidate}" ]]; then
      PREBUILT_SCRIPT_HOST="${candidate}"
      break
    fi
  done

  if [[ -n "${PREBUILT_SCRIPT_HOST}" ]]; then
    echo "==> Copying prebuilt kino-script-host from ${PREBUILT_SCRIPT_HOST}"
    cp "${PREBUILT_SCRIPT_HOST}" "${SCRIPT_HOST_DST}"
    chmod 755 "${SCRIPT_HOST_DST}"
  elif [[ -f "${SCRIPT_HOST_SRC}" ]] && command -v xcrun >/dev/null 2>&1 && xcrun --find swiftc >/dev/null 2>&1; then
    HOST_ARCH="$(uname -m)"
    SWIFT_OPT="-O"
    [[ "${PROFILE}" == "debug" ]] && SWIFT_OPT="-Onone"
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
  SCRIPT_LIBS_SRC="${REPO_ROOT}/dist/script-libraries"
  if [[ ! -f "${SCRIPT_LIBS_SRC}/three.js" ]] && [[ -d "${REPO_ROOT}/node_modules/three" ]] && command -v node >/dev/null 2>&1; then
    echo "==> Building the script libraries..."
    (cd "${REPO_ROOT}" && node backend/script-libraries.mjs)
  fi
  if [[ -f "${SCRIPT_LIBS_SRC}/three.js" ]]; then
    rm -rf "${RESOURCES_DIR}/script-libraries"
    cp -R "${SCRIPT_LIBS_SRC}" "${RESOURCES_DIR}/script-libraries"
  else
    echo "warning: dist/script-libraries missing (npm install, then npm run build); 3D and Rive script layers will not draw" >&2
  fi
fi

# Copy any optional prebuilt macOS Swift helpers if present
for helper in kino-recorder kino-cutout kino-measure kino-frames kino-voice; do
  for candidate in \
    "${REPO_ROOT}/.local/macos-tools/helpers/${helper}" \
    "${REPO_ROOT}/.local/macos-tools/dist/bin/${helper}"; do
    if [[ -x "${candidate}" ]]; then
      cp "${candidate}" "${HELPERS_DIR}/${helper}"
      chmod 755 "${HELPERS_DIR}/${helper}"
      ln -sf "../../Helpers/${helper}" "${RES_BIN_DIR}/${helper}"
      break
    fi
  done
done

# 5. Optional FFmpeg & FFprobe bundling (--bundle-ffmpeg)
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
        cp "${TOOL_PATH}" "${HELPERS_DIR}/${tool}"
        chmod 755 "${HELPERS_DIR}/${tool}"
      fi
      ln -sf "../../Helpers/${tool}" "${RES_BIN_DIR}/${tool}"
    else
      echo "error: --bundle-ffmpeg requested but '${tool}' was not found" >&2
      exit 1
    fi
  done
fi

# 6. Code signing (sign nested Mach-O helpers first, then deep-sign the .app bundle)
sign_item() {
  local target="$1"
  local deep_flag="${2:-}"
  if [[ "${SIGN_IDENTITY}" != "-" ]]; then
    if [[ -n "${deep_flag}" ]]; then
      codesign --force --deep --options runtime --timestamp --entitlements "${ENTITLEMENTS_SRC}" --sign "${SIGN_IDENTITY}" "${target}"
    else
      codesign --force --options runtime --timestamp --entitlements "${ENTITLEMENTS_SRC}" --sign "${SIGN_IDENTITY}" "${target}"
    fi
  else
    if [[ -n "${deep_flag}" ]]; then
      codesign --force --deep --sign - "${target}"
    else
      codesign --force --sign - "${target}"
    fi
  fi
}

echo "==> Signing ${OUT_PATH} (identity: ${SIGN_IDENTITY})..."
shopt -s nullglob
for helper_file in "${HELPERS_DIR}"/*; do
  if [[ -f "${helper_file}" && ! -L "${helper_file}" ]]; then
    sign_item "${helper_file}"
  fi
done
shopt -u nullglob
sign_item "${OUT_PATH}" --deep

echo "==> Bundle ready: ${OUT_PATH}"
du -sh "${OUT_PATH}"
