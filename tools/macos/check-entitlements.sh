#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Lists the entitlements of every Mach-O file of DIR (signed by sign-notarize.sh) and fails when
# one is missing or one too many against entitlements/binaries.txt (OliviaDB/oliviadb#869), or
# when a binary the list names is not in DIR.
# usage: check-entitlements.sh DIR     ($RCODESIGN names another rcodesign; the test does)
set -eu
DIR=${1:?usage: check-entitlements.sh DIR}
E=$(cd "$(dirname "$0")" && pwd)/entitlements
RCODESIGN=${RCODESIGN:-rcodesign}
keys() { sed -n 's/.*<key>\([^<]*\)<\/key>.*/\1/p' | sort -u; }
bad=0
for f in "$DIR"/*; do
  [ -f "$f" ] || continue
  case "$(file -b "$f")" in *Mach-O*) ;; *) continue ;; esac
  name=$(basename "$f")
  info=$("$RCODESIGN" print-signature-info "$f") || { echo "check-entitlements: cannot read the signature of $name" >&2; exit 1; }
  # The XML and the DER form (macOS reads the DER one): the keys of both, together and each.
  xml=$(printf '%s\n' "$info" | awk '/^ *entitlements_plist:/{on=1;next} /^ *[a-z_]+:/{on=0} on' | keys)
  der=$(printf '%s\n' "$info" | awk '/^ *entitlements_der_plist:/{on=1;next} /^ *[a-z_]+:/{on=0} on' | keys)
  ent=$(awk -v n="$name" '$1 == n { print $2 }' "$E/binaries.txt")
  want=
  [ -z "$ent" ] || want=$(keys < "$E/$ent")
  echo "check-entitlements: $name: $(printf '%s' "${xml:-none}" | tr '\n' ' ')"
  if [ "$xml" != "$want" ] || [ "$der" != "$want" ]; then
    echo "check-entitlements: $name must have exactly: ${want:-none}; it has: ${xml:-none} (DER: ${der:-none})" >&2
    bad=1
  fi
done
for name in $(awk '!/^#/ && NF { print $1 }' "$E/binaries.txt"); do
  [ -f "$DIR/$name" ] || { echo "check-entitlements: $name is in the list and not in $DIR" >&2; bad=1; }
done
exit $bad
