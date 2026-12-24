#!/usr/bin/env bash
#
# Fetch the ONNX Runtime library that kino.app carries, and print the folder that holds it with its
# license texts. A signed app may load only libraries signed with it, so the copy kino fetches into
# its data folder does not open there. Address, size and hashes are read from
# crates/kino-ml/src/onnx.rs, the one place that pins them.

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PINS="${REPO_ROOT}/crates/kino-ml/src/onnx.rs"

pin() {
  local value
  value="$(awk -F'"' -v key="$1:" '/^pub const ONNX_RUNTIME/ { on = 1 } on && $1 ~ "^ *" key " *$" { print $2; exit }' "${PINS}")"
  if [[ -z "${value}" ]]; then
    echo "error: no \"$1\" in ONNX_RUNTIME of ${PINS}" >&2
    exit 1
  fi
  printf '%s\n' "${value}"
}

is_hash() {
  [[ -f "$1" && "$(shasum -a 256 "$1" | awk '{ print $1 }')" == "$2" ]]
}

URL="$(pin url)"
ARCHIVE="$(pin archive)"
ARCHIVE_SHA="$(pin sha256)"
LIBRARY="$(pin library)"
LIBRARY_SHA="$(pin library_sha256)"
LICENSE="$(pin license)"

FOLDER="${REPO_ROOT}/.local/macos-tools/${ARCHIVE%.tgz}"
if ! is_hash "${FOLDER}/libonnxruntime.dylib" "${LIBRARY_SHA}" || [[ ! -f "${FOLDER}/NOTICES.txt" ]]; then
  WORK="$(mktemp -d)"
  trap 'rm -rf "${WORK}"' EXIT
  echo "==> Fetching ${URL}..." >&2
  curl --fail --silent --show-error --location --retry 3 --output "${WORK}/${ARCHIVE}" "${URL}"
  if ! is_hash "${WORK}/${ARCHIVE}" "${ARCHIVE_SHA}"; then
    echo "error: ${ARCHIVE} is not the pinned file (SHA-256 differs)" >&2
    exit 1
  fi
  NOTICES="$(dirname "${LICENSE}")/ThirdPartyNotices.txt"
  tar -xzf "${WORK}/${ARCHIVE}" -C "${WORK}" "${LIBRARY}" "${LICENSE}" "${NOTICES}"
  if ! is_hash "${WORK}/${LIBRARY}" "${LIBRARY_SHA}"; then
    echo "error: ${LIBRARY} is not the pinned library (SHA-256 differs)" >&2
    exit 1
  fi
  mkdir -p "${FOLDER}"
  cp "${WORK}/${LICENSE}" "${FOLDER}/LICENSE"
  cp "${WORK}/${NOTICES}" "${FOLDER}/NOTICES.txt"
  cp "${WORK}/${LIBRARY}" "${FOLDER}/libonnxruntime.dylib"
fi
printf '%s\n' "${FOLDER}"
