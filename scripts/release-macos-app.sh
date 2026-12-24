#!/usr/bin/env bash
#
# Build the release files of the Mac app: signed with a Developer ID, notarized by Apple.
#
#   target/release-files/kino-<version>-mac-<arch>.dmg   first install
#   target/release-files/kino-<version>-mac-<arch>.zip   what the app's updater downloads
#   target/release-files/kino-update.json                the update feed the app reads
#
# Upload all three to the GitHub release tagged v<version>. The app reads the feed of the
# newest release (crates/kino-platform/src/update_package.rs), so nothing else is needed.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

SIGN_IDENTITY=""
NOTARY_PROFILE="kino"
SKIP_BUILD=0
NOTARIZE=1
REPO_SLUG="bayshores/kino"

usage() {
  cat <<'USAGE'
Usage: scripts/release-macos-app.sh [options]

Options:
  --sign <identity>         Developer ID Application identity (default: the one in the keychain)
  --notary-profile <name>   notarytool keychain profile (default: kino)
  --skip-build              Reuse target/release/kino-app
  --skip-notarize           Sign only: for testing the updater on this Mac, never for a release
  -h, --help                Show this help
USAGE
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --sign) SIGN_IDENTITY="$2"; shift 2 ;;
    --notary-profile) NOTARY_PROFILE="$2"; shift 2 ;;
    --skip-build) SKIP_BUILD=1; shift ;;
    --skip-notarize) NOTARIZE=0; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "error: unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done

if [[ -z "${SIGN_IDENTITY}" ]]; then
  SIGN_IDENTITY="$(security find-identity -v -p codesigning | awk -F'"' '/Developer ID Application/ { print $2; exit }')"
fi
if [[ -z "${SIGN_IDENTITY}" ]]; then
  echo "error: no Developer ID Application certificate in the keychain (pass --sign)" >&2
  exit 1
fi

VERSION="$(awk -F'"' '/^version[[:space:]]*=[[:space:]]*"/ { print $2; exit }' "${REPO_ROOT}/Cargo.toml")"
case "$(uname -m)" in
  arm64) ARCH="arm64" ;;
  x86_64) ARCH="x64" ;;
  *) echo "error: unknown processor $(uname -m)" >&2; exit 1 ;;
esac

OUT_DIR="${REPO_ROOT}/target/release-files"
APP="${OUT_DIR}/kino.app"
ZIP="${OUT_DIR}/kino-${VERSION}-mac-${ARCH}.zip"
DMG="${OUT_DIR}/kino-${VERSION}-mac-${ARCH}.dmg"
FEED="${OUT_DIR}/kino-update.json"

rm -rf "${OUT_DIR}"
mkdir -p "${OUT_DIR}"

PACKAGE_ARGS=(--bundle-ffmpeg --sign "${SIGN_IDENTITY}" --out "${APP}")
if [[ "${SKIP_BUILD}" -eq 1 ]]; then
  PACKAGE_ARGS+=(--skip-build)
fi
bash "${SCRIPT_DIR}/package-macos-app.sh" "${PACKAGE_ARGS[@]}"
codesign --verify --deep --strict "${APP}"

# macOS lets a signed app load only libraries signed with it: ask the app itself, on an empty data
# folder, whether the one that runs the local AI models opens.
if [[ "${ARCH}" == "arm64" ]]; then
  EMPTY="$(mktemp -d)"
  SELF_CHECK="$("${APP}/Contents/MacOS/kino" --data-dir "${EMPTY}" doctor || true)"
  rm -rf "${EMPTY}"
  if ! grep -q '\[PASS\] Local AI' <<<"${SELF_CHECK}"; then
    echo "error: the signed app cannot run its local AI models:" >&2
    printf '%s\n' "${SELF_CHECK}" >&2
    exit 1
  fi
fi

notarize() {
  xcrun notarytool submit "$1" --keychain-profile "${NOTARY_PROFILE}" --wait
}

if [[ "${NOTARIZE}" -eq 1 ]]; then
  echo "==> Notarizing the app..."
  UPLOAD="${OUT_DIR}/notarize.zip"
  ditto -c -k --keepParent "${APP}" "${UPLOAD}"
  notarize "${UPLOAD}"
  rm -f "${UPLOAD}"
  xcrun stapler staple "${APP}"
  spctl --assess --type execute "${APP}"
fi

echo "==> Zipping ${ZIP}..."
ditto -c -k --keepParent "${APP}" "${ZIP}"

echo "==> Building ${DMG}..."
STAGE="${OUT_DIR}/dmg"
mkdir -p "${STAGE}"
cp -R "${APP}" "${STAGE}/kino.app"
ln -s /Applications "${STAGE}/Applications"
hdiutil create -quiet -volname "kino ${VERSION}" -srcfolder "${STAGE}" -ov -format UDZO "${DMG}"
rm -rf "${STAGE}"
codesign --force --timestamp --sign "${SIGN_IDENTITY}" "${DMG}"
if [[ "${NOTARIZE}" -eq 1 ]]; then
  echo "==> Notarizing the disk image..."
  notarize "${DMG}"
  xcrun stapler staple "${DMG}"
fi

# The feed is written last, from the finished zip, so its size and hash are the file's own.
ZIP_SHA="$(shasum -a 512 "${ZIP}" | awk '{ print $1 }')"
ZIP_SIZE="$(stat -f%z "${ZIP}")"
cat >"${FEED}" <<JSON
{
  "version": "${VERSION}",
  "files": [
    {
      "os": "macos",
      "arch": "${ARCH}",
      "url": "https://github.com/${REPO_SLUG}/releases/download/v${VERSION}/$(basename "${ZIP}")",
      "sha512": "${ZIP_SHA}",
      "size": ${ZIP_SIZE}
    }
  ]
}
JSON
rm -rf "${APP}"

echo "==> Release files:"
ls -lh "${OUT_DIR}"
echo "Publish: gh release create v${VERSION} --repo ${REPO_SLUG} --title \"kino ${VERSION}\" ${DMG} ${ZIP} ${FEED}"
