#!/usr/bin/env bash
set -euo pipefail

# Creates a steady self-signed code-signing certificate ("kino local dev") in your macOS login
# keychain so local rebuilds of kino.app keep Screen Recording, Input Monitoring, Accessibility,
# Microphone, and folder permissions instead of resetting them on every build.

CERT_NAME="${1:-kino local dev}"

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "error: setup-local-signing.sh is only for macOS" >&2
  exit 1
fi

if security find-identity -v -p codesigning 2>/dev/null | grep -Fq "\"${CERT_NAME}\""; then
  echo "Signing certificate \"${CERT_NAME}\" is already ready in your login keychain."
  exit 0
fi

TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/kino-local-sign.XXXXXX")"
trap 'rm -rf "${TMP_DIR}"' EXIT

cat > "${TMP_DIR}/cert.cfg" <<EOF
[ req ]
default_bits       = 2048
distinguished_name = req_dn
prompt             = no
x509_extensions    = codesign_ext

[ req_dn ]
CN = ${CERT_NAME}

[ codesign_ext ]
basicConstraints       = critical, CA:false
keyUsage               = critical, digitalSignature
extendedKeyUsage       = critical, codeSigning
subjectKeyIdentifier   = hash
EOF

echo "==> Generating self-signed code-signing certificate \"${CERT_NAME}\"..."
openssl req -x509 -newkey rsa:2048 -nodes -days 3650 \
  -config "${TMP_DIR}/cert.cfg" \
  -keyout "${TMP_DIR}/key.pem" \
  -out "${TMP_DIR}/cert.pem" 2>/dev/null

openssl pkcs12 -export -legacy \
  -inkey "${TMP_DIR}/key.pem" \
  -in "${TMP_DIR}/cert.pem" \
  -out "${TMP_DIR}/cert.p12" \
  -passout pass:kino-local-dev 2>/dev/null

LOGIN_KEYCHAIN="${HOME}/Library/Keychains/login.keychain-db"
echo "==> Importing into login keychain (macOS may ask to trust code signing)..."
security import "${TMP_DIR}/cert.p12" \
  -k "${LOGIN_KEYCHAIN}" \
  -P kino-local-dev \
  -T /usr/bin/codesign \
  -T /usr/bin/security >/dev/null

security add-trusted-cert -p codeSign -k "${LOGIN_KEYCHAIN}" "${TMP_DIR}/cert.pem"

echo "==> Ready. scripts/package-macos-app.sh will automatically sign with \"${CERT_NAME}\"."
