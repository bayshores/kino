#!/usr/bin/env bash
set -euo pipefail

# Fetch and SHA-256-verify the pinned script-layer libraries (Three.js + GLTFLoader and Rive)
# into .local/script-libraries/ without Node.js or npm. Reuses existing valid files offline.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

OUT_DIR="${REPO_ROOT}/.local/script-libraries"
CHECK_ONLY=0
OFFLINE=0

THREE_VERSION="0.187.0"
THREE_URL="https://registry.npmjs.org/three/-/three-${THREE_VERSION}.tgz"
THREE_TGZ_SHA256="ff540832ded0cfe919764d24a3d88f3e2a05f23303f876423e4f893841e90728"

RIVE_VERSION="2.54.0"
RIVE_URL="https://registry.npmjs.org/@rive-app/canvas-advanced-single/-/canvas-advanced-single-${RIVE_VERSION}.tgz"
RIVE_TGZ_SHA256="2256d68d769ed78ce6e67733aa07391e533a5407345de616e226e137e196ed30"

SHA_THREE_JS="104f56145899722094556490d787aae0617cc2fc3382f31df02d724ea1aee341"
SHA_THREE_CORE_JS="613e370f76638fdef83926642bf256dc9615684922de1ce1f63a8583e5d78578"
SHA_GLTF_LOADER_JS="532ac726e120039acbcd6cf54328c57acbf7b438176afaa6951257126d11bff1"
SHA_BUFFER_GEOM_UTILS_JS="7bda2a8ba836b2bcf67cb938d4b9e1bb5d1b1bc616817103ed858c0b58296ce7"
SHA_SKELETON_UTILS_JS="b1632a703206c3d830de9fcbe515696770d04b71a15ee6b50afa6d2c3298c86f"
SHA_THREE_LICENSE="8b378ebe60e2fe500158cb0ac71cb5e8b7d92953c2abcc63a0eb90499653b5bc"
SHA_RIVE_JS="6f01a1c03ebb3802ce5ee842f4c5abe90067fb50de244778d7e2d73f9ab80635"
SHA_RIVE_LICENSE="8a1efa755d19446b51a18e1c15f6308728da0b36283c4d38050698ad6954b69a"

RIVE_LICENSE_SRC="${REPO_ROOT}/assets/licenses/rive-wasm-LICENSE.txt"

usage() {
  cat <<'EOF'
Usage: fetch-script-libraries.sh [options]

Downloads and SHA-256-verifies pinned Three.js (0.187.0, with GLTFLoader) and
Rive Canvas (2.54.0) ESM modules plus their MIT licenses into .local/script-libraries/.

Options:
  --out <dir>    Destination directory (default: .local/script-libraries)
  --check        Verify existing files without downloading (exit 0 if valid)
  --offline      Do not download; fail if cached files are missing or invalid
  -h, --help     Show this help text
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --out)
      [[ $# -ge 2 ]] || { echo "error: --out requires a path" >&2; exit 2; }
      OUT_DIR="$2"
      shift 2
      ;;
    --out=*)
      OUT_DIR="${1#*=}"
      shift
      ;;
    --check)
      CHECK_ONLY=1
      shift
      ;;
    --offline)
      OFFLINE=1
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

sha256_file() {
  local file="$1"
  if command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "${file}" | awk '{ print $1 }'
  elif command -v sha256sum >/dev/null 2>&1; then
    sha256sum "${file}" | awk '{ print $1 }'
  else
    echo "error: neither shasum nor sha256sum is available" >&2
    exit 1
  fi
}

verify_file() {
  local path="$1"
  local expected="$2"
  [[ -f "${path}" ]] || return 1
  local actual
  actual="$(sha256_file "${path}")"
  [[ "${actual}" == "${expected}" ]]
}

verify_dir() {
  local dir="$1"
  verify_file "${dir}/three.js" "${SHA_THREE_JS}" &&
    verify_file "${dir}/three.core.js" "${SHA_THREE_CORE_JS}" &&
    verify_file "${dir}/gltf-loader.js" "${SHA_GLTF_LOADER_JS}" &&
    verify_file "${dir}/BufferGeometryUtils.js" "${SHA_BUFFER_GEOM_UTILS_JS}" &&
    verify_file "${dir}/SkeletonUtils.js" "${SHA_SKELETON_UTILS_JS}" &&
    verify_file "${dir}/LICENSE" "${SHA_THREE_LICENSE}" &&
    verify_file "${dir}/rive.js" "${SHA_RIVE_JS}" &&
    verify_file "${dir}/LICENSE-rive" "${SHA_RIVE_LICENSE}"
}

if verify_dir "${OUT_DIR}"; then
  echo "Verified script libraries in ${OUT_DIR} (three ${THREE_VERSION}, rive ${RIVE_VERSION})"
  exit 0
fi

if [[ "${CHECK_ONLY}" -eq 1 || "${OFFLINE}" -eq 1 ]]; then
  echo "error: script libraries missing or hash mismatch in ${OUT_DIR} (run scripts/fetch-script-libraries.sh)" >&2
  exit 1
fi

if [[ ! -f "${RIVE_LICENSE_SRC}" ]]; then
  echo "error: missing bundled Rive license at ${RIVE_LICENSE_SRC}" >&2
  exit 1
fi

if ! command -v curl >/dev/null 2>&1; then
  echo "error: curl is required to download script libraries" >&2
  exit 1
fi

TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/kino-script-libs.XXXXXX")"
trap 'rm -rf "${TMP_DIR}"' EXIT

download_and_verify() {
  local url="$1"
  local dst="$2"
  local expected="$3"
  local label="$4"
  echo "==> Downloading ${label}..."
  curl --fail --silent --show-error --location \
    --proto '=https' --proto-redir '=https' \
    --max-redirs 5 --max-filesize 67108864 \
    --output "${dst}" "${url}"
  local actual
  actual="$(sha256_file "${dst}")"
  if [[ "${actual}" != "${expected}" ]]; then
    echo "error: SHA-256 mismatch for ${label}: expected ${expected}, got ${actual}" >&2
    exit 1
  fi
}

THREE_TGZ="${TMP_DIR}/three-${THREE_VERSION}.tgz"
RIVE_TGZ="${TMP_DIR}/rive-${RIVE_VERSION}.tgz"

download_and_verify "${THREE_URL}" "${THREE_TGZ}" "${THREE_TGZ_SHA256}" "three ${THREE_VERSION}"
download_and_verify "${RIVE_URL}" "${RIVE_TGZ}" "${RIVE_TGZ_SHA256}" "@rive-app/canvas-advanced-single ${RIVE_VERSION}"

mkdir -p "${TMP_DIR}/three" "${TMP_DIR}/rive" "${TMP_DIR}/stage"

tar -xzf "${THREE_TGZ}" -C "${TMP_DIR}/three" \
  package/build/three.module.js \
  package/build/three.core.js \
  package/examples/jsm/loaders/GLTFLoader.js \
  package/examples/jsm/utils/BufferGeometryUtils.js \
  package/examples/jsm/utils/SkeletonUtils.js \
  package/LICENSE

tar -xzf "${RIVE_TGZ}" -C "${TMP_DIR}/rive" \
  package/canvas_advanced_single.mjs

cp "${TMP_DIR}/three/package/build/three.module.js" "${TMP_DIR}/stage/three.js"
cp "${TMP_DIR}/three/package/build/three.core.js" "${TMP_DIR}/stage/three.core.js"
cp "${TMP_DIR}/three/package/examples/jsm/loaders/GLTFLoader.js" "${TMP_DIR}/stage/gltf-loader.js"
cp "${TMP_DIR}/three/package/examples/jsm/utils/BufferGeometryUtils.js" "${TMP_DIR}/stage/BufferGeometryUtils.js"
cp "${TMP_DIR}/three/package/examples/jsm/utils/SkeletonUtils.js" "${TMP_DIR}/stage/SkeletonUtils.js"
cp "${TMP_DIR}/three/package/LICENSE" "${TMP_DIR}/stage/LICENSE"
cp "${TMP_DIR}/rive/package/canvas_advanced_single.mjs" "${TMP_DIR}/stage/rive.js"
cp "${RIVE_LICENSE_SRC}" "${TMP_DIR}/stage/LICENSE-rive"

if ! verify_dir "${TMP_DIR}/stage"; then
  echo "error: extracted script libraries failed SHA-256 verification" >&2
  exit 1
fi

mkdir -p "${OUT_DIR}"
for name in three.js three.core.js gltf-loader.js BufferGeometryUtils.js SkeletonUtils.js LICENSE rive.js LICENSE-rive; do
  mv -f "${TMP_DIR}/stage/${name}" "${OUT_DIR}/${name}"
done

echo "Fetched and verified script libraries in ${OUT_DIR} (three ${THREE_VERSION}, rive ${RIVE_VERSION})"
