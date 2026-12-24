#!/bin/sh
#
# Install the command line program on Linux x86_64, into ~/.local, without sudo:
#
#   curl -fsSL https://raw.githubusercontent.com/bayshores/kino/main/scripts/install.sh | sh
#
# Run it again to update. It never edits shell settings and never connects an agent.
# scripts/package-linux.sh makes the archive it installs.

set -eu

PROGRAM="kino"
REPO="bayshores/kino"
RELEASES="https://github.com/${REPO}/releases"
PREFIX="${HOME}/.local"
# Beside it, share/<program> also holds the person's projects: only this folder is replaced.
RESOURCES="share/${PROGRAM}/resources"

say() { printf '%s\n' "$*"; }

fail() {
  printf 'error: %s\n' "$*" >&2
  exit 1
}

usage() {
  cat <<USAGE
Usage: install.sh [--archive <file>]

Installs ${PROGRAM} into ${PREFIX} from the newest release at ${RELEASES}

Options:
  --archive <file>   Install this archive instead; <file>.sha256 must be beside it
  -h, --help         Show this help
USAGE
}

check_system() {
  case "$(uname -s)" in
    Linux) ;;
    Darwin) fail "this installs ${PROGRAM} on Linux. On a Mac, download the app from ${RELEASES}" ;;
    *) fail "there is no ${PROGRAM} download for $(uname -s) yet, only Linux x86_64 and the Mac app: ${RELEASES}" ;;
  esac
  case "$(uname -m)" in
    x86_64 | amd64) ;;
    *) fail "there is no ${PROGRAM} download for Linux on $(uname -m) yet, only x86_64" ;;
  esac
}

# Downloads the newest release's archive and its .sha256 into $work, and sets $archive.
download() {
  command -v curl >/dev/null 2>&1 || fail "curl is needed for the download: install it with your package manager"
  latest="$(curl -fsSL -o /dev/null -w '%{url_effective}' "${RELEASES}/latest")" ||
    fail "could not reach ${RELEASES}"
  tag="${latest##*/}"
  case "${tag}" in
    v[0-9]*) ;;
    *) fail "there is no published release yet: ${RELEASES}" ;;
  esac
  name="${PROGRAM}-${tag#v}-linux-x86_64.tar.gz"
  archive="${work}/${name}"
  say "Downloading ${name}"
  for file in "${name}" "${name}.sha256"; do
    curl -fsSL -o "${work}/${file}" "${RELEASES}/download/${tag}/${file}" ||
      fail "could not download ${file} from release ${tag}. Its files: ${RELEASES}/tag/${tag}"
  done
}

check_sum() {
  [ -f "${archive}" ] || fail "no such file: ${archive}"
  [ -f "${archive}.sha256" ] || fail "no checksum file: ${archive}.sha256"
  read -r wanted _ <"${archive}.sha256" || true
  got="$(sha256sum "${archive}")"
  got="${got%% *}"
  [ "${got}" = "${wanted}" ] || fail "the checksum of ${archive##*/} is wrong, so nothing was installed.
  expected ${wanted}
  got      ${got}"
}

# What the system package manager calls the packages, or nothing on an unknown system.
packages() {
  family=""
  if [ -r /etc/os-release ]; then
    family="$(. /etc/os-release && printf ' %s %s ' "${ID:-}" "${ID_LIKE:-}")"
  fi
  case "${family}" in
    *" debian "* | *" ubuntu "*) say "  sudo apt install ffmpeg mesa-vulkan-drivers" ;;
    *" fedora "*)
      say "  sudo dnf install mesa-vulkan-drivers"
      say "  FFmpeg with H.264 (libx264) is in RPM Fusion: https://rpmfusion.org/Configuration"
      say "  After adding it: sudo dnf install ffmpeg --allowerasing"
      ;;
    *) say "  Install FFmpeg 5.1 or newer and a Vulkan driver (Mesa has one) with your package manager." ;;
  esac
}

# Says what the system still lacks. Nothing here stops the install.
check_needs() {
  missing=""
  lacks() {
    missing="yes"
    say "Missing: $1"
  }
  if ! command -v ffmpeg >/dev/null 2>&1 || ! command -v ffprobe >/dev/null 2>&1; then
    lacks "FFmpeg. ${PROGRAM} cannot import or export video without it."
  else
    ffmpeg -hide_banner -h long 2>/dev/null | grep -q '^ *-fps_mode' ||
      lacks "FFmpeg 5.1 or newer. The one here is older; newer ones: https://ffmpeg.org/download.html"
    ffmpeg -hide_banner -encoders 2>/dev/null | grep -q ' libx264 ' ||
      lacks "H.264 in FFmpeg (libx264). The one here cannot write MP4 files for ${PROGRAM}."
  fi
  set -- /usr/share/vulkan/icd.d/*.json /etc/vulkan/icd.d/*.json /usr/local/share/vulkan/icd.d/*.json
  driver=""
  for file in "$@"; do
    if [ -f "${file}" ]; then driver="yes"; fi
  done
  [ -n "${driver}" ] || lacks "a Vulkan driver. ${PROGRAM} draws with it, also without a graphics card."
  if [ -n "${missing}" ]; then
    say "To install what is missing:"
    packages
  fi
}

main() {
  archive=""
  while [ $# -gt 0 ]; do
    case "$1" in
      --archive)
        [ $# -ge 2 ] || fail "--archive needs a file"
        archive="$2"
        shift 2
        ;;
      -h | --help)
        usage
        exit 0
        ;;
      *) fail "unknown option: $1 (see --help)" ;;
    esac
  done
  check_system

  # In the folder it installs into, so the last step is a rename.
  mkdir -p "${PREFIX}/share/${PROGRAM}"
  work="$(mktemp -d "${PREFIX}/share/${PROGRAM}/.install-XXXXXX")"
  trap 'rm -rf "${work}"' EXIT
  trap 'exit 1' HUP INT TERM

  [ -n "${archive}" ] || download
  check_sum
  mkdir "${work}/new"
  tar -xzf "${archive}" -C "${work}/new" --strip-components=1
  [ -f "${work}/new/bin/${PROGRAM}" ] && [ -d "${work}/new/${RESOURCES}" ] ||
    fail "${archive##*/} is not a ${PROGRAM} archive"

  # A program that cannot run here never replaces one that does.
  start="$("${work}/new/bin/${PROGRAM}" --version 2>&1)" || case "${start}" in
    *GLIBC*) fail "this system is too old for ${PROGRAM}: it needs a newer C library (glibc).
${start}" ;;
    *) fail "${PROGRAM} cannot run on this system, so nothing was installed.
${start}" ;;
  esac

  mkdir -p "${PREFIX}/bin"
  if [ -e "${PREFIX}/${RESOURCES}" ]; then
    mv "${PREFIX}/${RESOURCES}" "${work}/old"
  fi
  mv "${work}/new/${RESOURCES}" "${PREFIX}/${RESOURCES}"
  mv -f "${work}/new/bin/${PROGRAM}" "${PREFIX}/bin/${PROGRAM}"
  say "Installed ${PREFIX}/bin/${PROGRAM}"

  check_needs
  case ":${PATH}:" in
    *":${PREFIX}/bin:"*) ;;
    *)
      say "${PREFIX}/bin is not on your PATH. Add this line to your shell settings (such as ~/.bashrc or ~/.zshrc):"
      say "  export PATH=\"\$HOME/.local/bin:\$PATH\""
      ;;
  esac
  say "To check the setup: ${PROGRAM} doctor"
}

# Last line on purpose: a download cut off halfway runs nothing.
main "$@"
