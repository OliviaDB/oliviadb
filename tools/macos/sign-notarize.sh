#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Sign the macOS binaries and libraries in DIR with the Developer ID Application certificate
# (hardened runtime, secure timestamp) and notarise them with Apple's notary service, on a Linux
# host, with rcodesign (apple-codesign, pinned in tools/macos/cross-tools.sh; OliviaDB/oliviadb#372).
# Apple: "Notarizing macOS software before distribution" and "Customizing the notarization
# workflow" (developer.apple.com/documentation/security); the hardened runtime is the code
# signature flag "runtime"; the notary service is the App Store Connect "Notary API", reached
# with an API key. A bare Mach-O cannot be stapled: Gatekeeper fetches the ticket online at
# first launch.
# Environment: MACOS_CERT_P12 (base64), MACOS_CERT_PASSWORD, APPLE_API_KEY_P8 (base64),
# APPLE_API_KEY_ID, APPLE_API_ISSUER_ID; APPLE_TEAM_ID is checked against the signature when
# set. With MACOS_CERT_P12 every step must succeed. Without it the script FAILS (exit 1): a
# release must never publish unsigned binaries with a green step. A private or fork build that
# may stay unsigned says so with OLIVIADB_UNSIGNED_OK=1 (the release workflow sets it everywhere
# but in the public repository): the script then prints "UNSIGNED BUILD", writes UNSIGNED.txt
# into DIR (it ends up in the archive) and exits 0.
# OLIVIADB_SIGN_TEST_ONLY=1 (tests only, never set by a workflow) stops after signing and
# verifying, and needs no API key: it is how a self-signed test certificate is checked.
set -eu
DIR=${1:?usage: sign-notarize.sh DIR}
HERE=$(cd "$(dirname "$0")" && pwd)
if [ -z "${MACOS_CERT_P12:-}" ]; then
  if [ "${OLIVIADB_UNSIGNED_OK:-}" = "1" ]; then
    echo "sign-notarize: UNSIGNED BUILD: no certificate configured and OLIVIADB_UNSIGNED_OK=1; the binaries are not signed with a Developer ID and not notarised"
    printf '%s\n' "These macOS binaries are not signed with a Developer ID and not notarised (a private or fork build)." > "$DIR/UNSIGNED.txt"
    exit 0
  fi
  echo "sign-notarize: no certificate configured (MACOS_CERT_P12 is empty): refusing to go on, the binaries would be published unsigned. Set the signing secrets, or OLIVIADB_UNSIGNED_OK=1 for a private or fork build." >&2
  exit 1
fi
: "${MACOS_CERT_PASSWORD:?}"
if [ "${OLIVIADB_SIGN_TEST_ONLY:-}" != "1" ]; then
  : "${APPLE_API_KEY_P8:?}" "${APPLE_API_KEY_ID:?}" "${APPLE_API_ISSUER_ID:?}"
fi
command -v rcodesign >/dev/null || { echo "sign-notarize: rcodesign not found (tools/macos/cross-tools.sh installs it)" >&2; exit 1; }
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
umask 077
printf '%s' "$MACOS_CERT_P12" | base64 --decode > "$T/cert.p12"
printf '%s' "$MACOS_CERT_PASSWORD" > "$T/cert.pw"
macho=""
for f in "$DIR"/*; do
  [ -f "$f" ] || continue
  case "$(file -b "$f")" in
    *Mach-O*)
      # --code-signature-flags runtime: the hardened runtime; the timestamp is Apple's server
      # (the default of --timestamp-url), which notarisation requires.
      # Entitlements for the binaries entitlements/binaries.txt names, none for the others.
      ent=$(awk -v n="$(basename "$f")" '$1 == n { print $2 }' "$HERE/entitlements/binaries.txt")
      rcodesign sign --p12-file "$T/cert.p12" --p12-password-file "$T/cert.pw" --code-signature-flags runtime ${ent:+--entitlements-xml-file "$HERE/entitlements/$ent"} "$f" "$T/signed"
      cat "$T/signed" > "$f"; rm -f "$T/signed"
      rcodesign verify "$f"
      if [ -n "${APPLE_TEAM_ID:-}" ]; then
        rcodesign print-signature-info "$f" | grep -q "$APPLE_TEAM_ID" || { echo "sign-notarize: $f is not signed by team $APPLE_TEAM_ID" >&2; exit 1; }
      fi
      macho="$macho $f";;
  esac
done
[ -n "$macho" ] || { echo "sign-notarize: no Mach-O file in $DIR" >&2; exit 1; }
if [ "${OLIVIADB_SIGN_TEST_ONLY:-}" = "1" ]; then
  echo "sign-notarize: signed (test only, not notarised)"
  exit 0
fi
printf '%s' "$APPLE_API_KEY_P8" | base64 --decode > "$T/key.p8"
rcodesign encode-app-store-connect-api-key --output-path "$T/key.json" "$APPLE_API_ISSUER_ID" "$APPLE_API_KEY_ID" "$T/key.p8"
( cd "$DIR" && zip -q -r -X "$T/notarize.zip" . )
# The submit command exits non-zero when the notary rejects or times out; "Accepted" must show too.
rc=0
rcodesign notary-submit --api-key-file "$T/key.json" --wait --max-wait-seconds 1800 "$T/notarize.zip" > "$T/result.txt" 2>&1 || rc=$?
cat "$T/result.txt"
[ "$rc" -eq 0 ] && grep -qi "accepted" "$T/result.txt" || { echo "sign-notarize: the notary did not report Accepted" >&2; exit 1; }
echo "sign-notarize: signed and notarised (Accepted)"
