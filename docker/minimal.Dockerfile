# SPDX-License-Identifier: Apache-2.0
# OliviaDB core image on a minimal base (docs/docker.md, "The minimal image"): the same
# binaries and entrypoint as docker/Dockerfile on distroless (Debian 13 "cc": glibc, libgcc,
# CA certificates, tzdata, no shell, no package manager), with dash and the few
# coreutils programs the entrypoint script needs, and the static tini as PID 1. It has no openssl: the image never makes a certificate, so it runs in the mode
# OLIVIADB_AUTH=external only (credentials and TLS by reference), the mode the Helm chart
# uses and the marketplaces' images are built for.
#
#   docker build -f docker/minimal.Dockerfile -t oliviadb:minimal \
#     --build-arg OLIVIADB_REVISION="$(git rev-parse HEAD)" .
#
# Scan result and what was weighed: docs/docker.md, "The minimal image".

# rust:1.100-trixie, pinned by digest (Dependabot keeps tag and digest current).
FROM rust:1.100-trixie@sha256:df62ac7989cb1de3fe91497ed50fdb5148534baafcb75bdabef0a5f7b965f7a2 AS build
# The toolchain of the image: without this, the components rust-toolchain.toml lists are downloaded.
ENV RUSTUP_TOOLCHAIN=1.100.1
WORKDIR /src
COPY . .
# The commit the programs report (.git is not in the build context).
ARG OLIVIADB_REVISION=unknown
ENV OLIVIADB_REVISION=${OLIVIADB_REVISION}
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p oliviadb-server -p oliviadb-ops -p oliviadb-sql -p oliviadb-mcp --features oliviadb-server/models,oliviadb-mcp/models \
 && mkdir -p /out \
 && cp target/release/oliviadb-server target/release/oliviadb target/release/oliviadb-sql-server target/release/oliviadb-mcp /out/ \
 && mkdir -p /notices \
 && printf '%s\n' "${OLIVIADB_REVISION}" > /oliviadb-revision \
 && cp "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" /notices/COPYRIGHT-rust-std.html

# The base of the image, named here for the list of its packages too.
FROM gcr.io/distroless/cc-debian13:nonroot@sha256:147226966a55b5d45e282d5c504872f2b0abcc2ef2a3a7eba44f8e175f872bdd AS base

# dash, GNU coreutils and sed from Debian main, and the static tini, only to be copied (with the
# shared libraries `ldd` names that the distroless base does not have): nothing of this stage is in
# the image. The entrypoint is a shell script and needs sh, od, tr, sed, cut, sha256sum, head, cat,
# paste, sleep, rm, mkdir and mv. These are separate programs: the image has no busybox, so no
# wget, nc or other network applet, no curl, no openssl, no package manager.
FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0 AS tools
ARG OLIVIADB_VERSION=dev
RUN --mount=type=bind,source=docker/image-sources.sh,target=/image-sources.sh \
    --mount=type=bind,from=base,source=/var/lib/dpkg/status.d,target=/base/status.d \
    --mount=type=bind,from=base,source=/usr/share/doc,target=/base/doc \
    apt-get update && apt-get upgrade -y --no-install-recommends \
 && apt-get install -y --no-install-recommends dash coreutils sed tini \
 && mkdir -p /rootfs/usr/bin /rootfs/data && chmod 0775 /rootfs/data \
 && cp /usr/bin/tini-static /rootfs/usr/bin/tini \
 && for t in dash od tr sed cut sha256sum head cat paste sleep rm mkdir mv; do cp "$(command -v $t)" "/rootfs/usr/bin/$t"; done \
 && ln -s dash /rootfs/usr/bin/sh \
 && for t in dash od tr sed cut sha256sum head cat paste sleep rm mkdir mv; do ldd "/rootfs/usr/bin/$t" | awk '$3 ~ /^\// {print $3}'; done | sort -u \
    | grep -v -E '/(libc|libm|libdl|libpthread|librt|libresolv|libgcc_s|ld-linux[^/]*)\.so' \
    | while read -r lib; do d=/rootfs/usr$(dirname "$lib"); mkdir -p "$d"; cp -L "$lib" "$d/"; done \
 && { echo /usr/bin/tini-static; find /rootfs/usr -type f ! -path '/rootfs/usr/share/*' ! -name tini | sed 's,^/rootfs,,'; } > /tmp/files \
 && while read -r f; do \
        pkg=$(dpkg -S "$f" 2>/dev/null || dpkg -S "${f#/usr}") || { echo "no package owns $f"; exit 1; }; echo "${pkg%%:*}"; done < /tmp/files > /tmp/pkgs.all \
 && sort -u /tmp/pkgs.all > /tmp/pkgs \
 && while read -r p; do mkdir -p "/rootfs/usr/share/doc/$p" && cp "/usr/share/doc/$p/copyright" "/rootfs/usr/share/doc/$p/" || exit 1; done < /tmp/pkgs \
 && cp -r /usr/share/common-licenses /rootfs/usr/share/ \
 && sh /image-sources.sh status /base/status.d /base/doc > /tmp/records \
 && for p in $(cat /tmp/pkgs); do dpkg-query -W -f "\${Package} \${Version} \${source:Package} \${source:Version} /usr/share/doc/$p/copyright\n" "$p"; done >> /tmp/records \
 && mkdir -p /rootfs/usr/share/doc/oliviadb \
 && sh /image-sources.sh deb < /tmp/records > /rootfs/usr/share/doc/oliviadb/SOURCES.txt

# gcr.io/distroless/cc-debian13:nonroot (user 65532; the entrypoint runs as 65532:0), pinned by
# digest (Dependabot keeps tag and digest current).
FROM base
ARG OLIVIADB_REVISION=unknown
ARG OLIVIADB_VERSION=dev
ARG OLIVIADB_SOURCE=https://github.com/OliviaDB/oliviadb
ARG OLIVIADB_CREATED=1970-01-01T00:00:00Z
LABEL org.opencontainers.image.title="OliviaDB" \
      org.opencontainers.image.description="OliviaDB server: network API, agent memory (minimal image, credentials by reference)" \
      org.opencontainers.image.created="${OLIVIADB_CREATED}" \
      org.opencontainers.image.url="https://olivia-db.com" \
      org.opencontainers.image.documentation="https://olivia-db.com/docs/" \
      org.opencontainers.image.vendor="OliviaDB" \
      org.opencontainers.image.source="${OLIVIADB_SOURCE}" \
      org.opencontainers.image.revision="${OLIVIADB_REVISION}" \
      com.olivia-db.build.profile="release" \
      org.opencontainers.image.version="${OLIVIADB_VERSION}" \
      org.opencontainers.image.licenses="Apache-2.0" \
      org.opencontainers.image.base.name="gcr.io/distroless/cc-debian13:nonroot"
COPY --from=tools /rootfs/ /
COPY --from=build /out/ /usr/local/bin/
COPY docker/entrypoint.sh /usr/local/bin/oliviadb-entrypoint
COPY LICENSE LICENSE.md NOTICE THIRD_PARTY.md THIRD_PARTY_LICENSES.txt /usr/share/doc/oliviadb/
COPY --from=build /oliviadb-revision /etc/oliviadb-revision
COPY --from=build /notices/ /usr/share/doc/oliviadb/
# OpenShift (docs/kubernetes.md): the platform runs the container under an arbitrary UID of
# group 0: /data is root:root mode 0775, so group 0 writes to it.
COPY --from=tools /rootfs/data /data
ENV OLIVIADB_AUTH=external OLIVIADB_DEMO=0 OLIVIADB_SQL=0 OLIVIADB_NATIVE=0 HOME=/data
USER 65532:0
WORKDIR /data
VOLUME ["/data"]
EXPOSE 8443 7655
HEALTHCHECK --interval=10s --timeout=3s --start-period=30s --retries=3 \
  CMD ["/usr/local/bin/oliviadb-entrypoint", "--health"]
ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/oliviadb-entrypoint"]
