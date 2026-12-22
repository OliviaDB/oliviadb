#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Test of check-entitlements.sh. Runs everywhere: the files are bare Mach-O headers and a stand-in
# for rcodesign prints, in the form of `rcodesign print-signature-info`, the entitlements the file
# FILE.keys names. With rcodesign and a macOS C compiler at hand, sign-notarize.sh's own signing
# (test certificate) is checked as well.
set -u
cd "$(dirname "$0")" || exit 1
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
fail() { echo "test-check-entitlements: $*" >&2; exit 1; }
K=com.apple.security.cs.disable-library-validation
cat > "$T/rcodesign" <<'EOS'
#!/bin/sh
printf '        entitlements_plist:\n'
while read -r k; do printf "        - '  <key>%s</key>'\n" "$k"; done < "$2.keys" 2>/dev/null
printf '        entitlements_der_plist:\n'
while read -r k; do printf "        - '    <key>%s</key>'\n" "$k"; done < "$2.keys" 2>/dev/null
printf '        cms: null\n'
EOS
chmod +x "$T/rcodesign"
archive() { # a directory as the release has it: the three listed programs and two others
  rm -rf "$T/a"; mkdir "$T/a"
  for n in oliviadb oliviadb-server oliviadb-dlirun oliviadb-cobc liboliviadb_dli.dylib; do
    printf '\317\372\355\376\014\000\000\001\000\000\000\000\002\000\000\000\000\000\000\000\000\000\000\000\000\000\000\000\000\000\000\000' > "$T/a/$n"
  done
  for n in oliviadb oliviadb-server oliviadb-dlirun; do echo $K > "$T/a/$n.keys"; done
}
check() { RCODESIGN="$T/rcodesign" sh ./check-entitlements.sh "$T/a" > "$T/out" 2>&1; }
# The list itself is pinned: these three programs, this one entitlement.
[ "$(grep -v '^#' entitlements/binaries.txt | sort)" = "$(printf '%s disable-library-validation.plist\n' oliviadb oliviadb-dlirun oliviadb-server)" ] ||
  fail "entitlements/binaries.txt is not the pinned list"
[ "$(sed -n 's/.*<key>\(.*\)<\/key>.*/\1/p' entitlements/*.plist)" = "$K" ] || fail "an entitlements file grants something else"
archive; check || fail "the expected archive is refused: $(cat "$T/out")"
[ "$(grep -c '^check-entitlements: ' "$T/out")" = 5 ] || fail "not every Mach-O is listed: $(cat "$T/out")"
archive; rm "$T/a/oliviadb-dlirun.keys"; check && fail "a missing entitlement passes"
grep -q 'oliviadb-dlirun must have exactly' "$T/out" || fail "the failure does not name the binary: $(cat "$T/out")"
archive; echo $K > "$T/a/oliviadb-cobc.keys"; check && fail "an entitlement on an unlisted binary passes"
archive; echo com.apple.security.get-task-allow >> "$T/a/oliviadb-dlirun.keys"; check && fail "an extra entitlement passes"
archive; rm "$T/a/oliviadb-dlirun"; check && fail "a listed binary that is not there passes"
if command -v rcodesign >/dev/null 2>&1 && [ "$(uname -s)" = Darwin ]; then
  mkdir "$T/r"; echo 'int main(void){return 0;}' > "$T/m.c"
  for n in oliviadb oliviadb-server oliviadb-dlirun oliviadb-cobc; do cc "$T/m.c" -o "$T/r/$n" || fail "cc"; done
  rcodesign generate-self-signed-certificate --person-name "OliviaDB test" --p12-file "$T/t.p12" --p12-password pw >/dev/null 2>&1 || fail "no test certificate"
  MACOS_CERT_P12=$(base64 < "$T/t.p12" | tr -d '\n') MACOS_CERT_PASSWORD=pw OLIVIADB_SIGN_TEST_ONLY=1 sh ./sign-notarize.sh "$T/r" >"$T/s.out" 2>&1 || fail "signing failed: $(cat "$T/s.out")"
  sh ./check-entitlements.sh "$T/r" >"$T/out" 2>&1 || fail "what sign-notarize.sh signed is refused: $(cat "$T/out")"
fi
echo "test-check-entitlements: ok"
