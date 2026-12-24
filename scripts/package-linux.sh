#!/usr/bin/env bash
#
# Build the Linux download: the command line program, the files it reads, and the licenses.
#
#   target/release-files/kino-<version>-linux-x86_64.tar.gz
#   target/release-files/kino-<version>-linux-x86_64.tar.gz.sha256
#
# Upload both to the GitHub release tagged v<version>: scripts/install.sh downloads them from the
# newest release. Build on the oldest system to support: the program needs the C library (glibc)
# of the system it was built on, or a newer one.

set -euo pipefail

# The program's name, also in scripts/install.sh and RESOURCE_FOLDERS (kino-platform resources.rs).
PROGRAM="kino"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
SKIP_BUILD=0

usage() {
  cat <<'USAGE'
Usage: scripts/package-linux.sh [options]

Options:
  --skip-build   Reuse the program in target/release
  -h, --help     Show this help
USAGE
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --skip-build) SKIP_BUILD=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "error: unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done

if [[ "$(uname -s)-$(uname -m)" != "Linux-x86_64" ]]; then
  echo "error: package-linux.sh must run on Linux x86_64" >&2
  exit 1
fi

VERSION="$(awk -F'"' '/^version[[:space:]]*=[[:space:]]*"/ { print $2; exit }' "${REPO_ROOT}/Cargo.toml")"
ARCHIVE="${PROGRAM}-${VERSION}-linux-x86_64"
OUT_DIR="${REPO_ROOT}/target/release-files"
STAGE="${OUT_DIR}/${ARCHIVE}"
RESOURCES="${STAGE}/share/${PROGRAM}/resources"

if [[ "${SKIP_BUILD}" -eq 0 ]]; then
  cargo build --locked --release --manifest-path "${REPO_ROOT}/Cargo.toml" -p kino-cli
fi

rm -rf "${STAGE}"
mkdir -p "${STAGE}/bin" "${RESOURCES}/skills" "${RESOURCES}/licenses"

install -m 755 "${REPO_ROOT}/target/release/kino" "${STAGE}/bin/${PROGRAM}"
strip "${STAGE}/bin/${PROGRAM}"

# The catalogs (sounds, fonts to fetch, moves, search vectors) and the instructions for agents.
# Inter, Montserrat and Noto Serif are inside the program.
cp "${REPO_ROOT}"/assets/*.json "${RESOURCES}/"
cp -R "${REPO_ROOT}/skills/kino" "${REPO_ROOT}/skills/launch-video" "${RESOURCES}/skills/"

cp "${REPO_ROOT}/LICENSE" "${REPO_ROOT}/THIRD_PARTY_NOTICES.md" "${RESOURCES}/licenses/"
cp "${REPO_ROOT}"/assets/licenses/*.txt "${REPO_ROOT}"/assets/voice/*.txt "${RESOURCES}/licenses/"
cp "${REPO_ROOT}/assets/fonts/OFL.txt" "${RESOURCES}/licenses/Inter-OFL.txt"
cp "${REPO_ROOT}"/assets/fonts/*-OFL.txt "${RESOURCES}/licenses/"

tar -C "${OUT_DIR}" --owner=0 --group=0 --numeric-owner --sort=name -czf "${OUT_DIR}/${ARCHIVE}.tar.gz" "${ARCHIVE}"
(cd "${OUT_DIR}" && sha256sum "${ARCHIVE}.tar.gz" > "${ARCHIVE}.tar.gz.sha256")

echo "==> Biggest folders, unpacked:"
(cd "${OUT_DIR}" && du -h "${ARCHIVE}" | sort -rh | head -n 10)
rm -rf "${STAGE}"
echo "==> Archive:"
ls -lh "${OUT_DIR}/${ARCHIVE}.tar.gz"
cat "${OUT_DIR}/${ARCHIVE}.tar.gz.sha256"
