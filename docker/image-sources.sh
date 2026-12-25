#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Where the source of each GPL or LGPL package of an image is, in the version that is in it.
# Run while the image is built, so that the list is the image's own.
#
#   image-sources.sh dpkg                  records of every installed Debian package
#   image-sources.sh status DIR DOCDIR     records of a distroless status.d directory
#   image-sources.sh deb  < records        the file, from records
#   image-sources.sh rpm                   the file, from the installed RPM packages
# A record is "package version source-package source-version copyright-file".
# OLIVIADB_VERSION names the release whose source archive the file points to.
set -eu
header() {
    version=${OLIVIADB_VERSION:-dev}
    archive="ghcr.io/oliviadb/oliviadb-sources:${version#v}-$1"
    echo "The GPL and LGPL packages in this image, and the address of the source of exactly the"
    echo "version that is here. Their licence texts and copyright files are in the image."
    echo "The sources of each release are also published next to its images, as $archive."
    echo
}
case "$1" in
dpkg)
    dpkg-query -W -f '${Package} ${Version} ${source:Package} ${source:Version}\n' |
        while read -r p v s sv; do echo "$p $v $s $sv /usr/share/doc/$p/copyright"; done
    ;;
status)
    for f in "$2"/*; do
        case "$f" in *.md5sums) continue ;; esac
        awk -v doc="$3" '
            function out() { if (p != "") { if (s == "") s = p; if (sv == "") sv = v
                             print p, v, s, sv, doc "/" p "/copyright" } p = s = sv = v = "" }
            /^Package: / { out(); p = $2 }
            /^Version: / { v = $2 }
            /^Source: /  { s = $2; if (NF > 2) { sv = $3; gsub(/[()]/, "", sv) } }
            END { out() }' "$f"
    done
    ;;
deb)
    header debian
    sort -u | while read -r p v s sv doc; do
        # A package without a readable copyright file is listed, not left out.
        if [ ! -f "$doc" ] || grep -qE 'GPL|General Public License' "$doc"; then
            echo "$p $v (source $s $sv)  https://snapshot.debian.org/package/$s/$sv/"
        fi
    done | sort -u
    ;;
rpm)
    header ubi
    arch=$(uname -m)
    rpm -qa --qf '%{NAME} %{VERSION}-%{RELEASE} %{SOURCERPM} %{LICENSE}\n' | sort |
        while read -r p v s licence; do
            case "$licence" in
            *GPL*)
                first=$(printf %s "$s" | cut -c1 | tr '[:upper:]' '[:lower:]')
                echo "$p $v (source $s)  https://cdn-ubi.redhat.com/content/public/ubi/dist/ubi10/10/$arch/baseos/source/SRPMS/Packages/$first/$s"
                ;;
            esac
        done
    ;;
*) echo "image-sources.sh: unknown mode $1" >&2; exit 2 ;;
esac
