# SPDX-License-Identifier: Apache-2.0
# OliviaDB image on Red Hat Universal Base Image 10 (docs/docker.md): the build
# for OpenShift or a policy that asks for a Red Hat base (a UBI base, a non-root user, the labels name,
# vendor, version, release, summary, description and maintainer, a /licenses directory with the
# licence texts), for OpenShift. Same server and entrypoint as docker/minimal.Dockerfile and, like
# it, only in the mode OLIVIADB_AUTH=external (credentials and TLS by reference, the Helm chart's
# mode): there is no openssl in the image.
#
#   docker build -f docker/ubi.Dockerfile -t oliviadb-ubi:dev \
#     --build-arg OLIVIADB_REVISION="$(git rev-parse HEAD)" .
#   helm install ... --set image.repository=oliviadb/oliviadb-ubi
#
# The server is compiled on UBI 10 as well, so that it needs only the glibc of the image it runs in.

FROM registry.access.redhat.com/ubi10/ubi@sha256:ed981255cbea5a1bab30f599846805f28e16c15eb56a8c3d780978cf2fa0c552 AS build
# The toolchain of rust-toolchain.toml, from rustup-init of a fixed version, checked against its
# SHA-256 (static.rust-lang.org/rustup/archive/VERSION/TRIPLE/rustup-init.sha256).
ARG RUST_TOOLCHAIN=1.100.1
ARG RUSTUP_VERSION=1.29.4
ARG RUSTUP_SHA256_X86_64=dd881cd289f588cae10e098b675fe77e2dc66cba7246a2ef2381f33a0f363c13
ARG RUSTUP_SHA256_AARCH64=62688ed6e38d7331725d3d7d6029811188350be85d74f07f6edf22929a8a9125
RUN dnf install -y --setopt=install_weak_deps=0 gcc gcc-c++ make cmake perl-FindBin perl-IPC-Cmd curl-minimal ca-certificates \
 && dnf clean all \
 && arch=$(uname -m) \
 && case "$arch" in x86_64) sum=$RUSTUP_SHA256_X86_64 ;; aarch64) sum=$RUSTUP_SHA256_AARCH64 ;; *) echo "no rustup-init hash for $arch" >&2; exit 1 ;; esac \
 && curl --proto '=https' --tlsv1.2 -fsSL -o /tmp/rustup-init "https://static.rust-lang.org/rustup/archive/$RUSTUP_VERSION/$arch-unknown-linux-gnu/rustup-init" \
 && echo "$sum  /tmp/rustup-init" | sha256sum -c - \
 && chmod +x /tmp/rustup-init \
 && /tmp/rustup-init -y --profile minimal --default-toolchain "$RUST_TOOLCHAIN" \
 && rm /tmp/rustup-init
# The toolchain just installed: without this, the components rust-toolchain.toml lists are downloaded.
ENV PATH=/root/.cargo/bin:$PATH RUSTUP_TOOLCHAIN=$RUST_TOOLCHAIN
WORKDIR /src
COPY . .
# The commit the programs report (.git is not in the build context).
ARG OLIVIADB_REVISION=unknown
ENV OLIVIADB_REVISION=${OLIVIADB_REVISION}
RUN --mount=type=cache,target=/root/.cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p oliviadb-server -p oliviadb-ops -p oliviadb-sql -p oliviadb-mcp --features oliviadb-server/models,oliviadb-mcp/models \
 && mkdir -p /out \
 && cp target/release/oliviadb-server target/release/oliviadb target/release/oliviadb-sql-server target/release/oliviadb-mcp /out/ \
 && mkdir -p /notices \
 && printf '%s\n' "${OLIVIADB_REVISION}" > /oliviadb-revision \
 && cp "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" /notices/COPYRIGHT-rust-std.html

# The static tini, only to be copied (UBI has no tini package).
FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979 AS tini
RUN apt-get update && apt-get install -y --no-install-recommends tini && cp /usr/bin/tini-static /tini && cp /usr/share/doc/tini/copyright /tini.copyright

FROM registry.access.redhat.com/ubi10/ubi-minimal@sha256:370f1ad9dd0476c032fd13e8d62804ae1d076721300eaa28146ca4c9a9fe0686
ARG OLIVIADB_VERSION=dev
ARG OLIVIADB_REVISION=unknown
ARG OLIVIADB_RELEASE=1
ARG OLIVIADB_SOURCE=https://github.com/OliviaDB/oliviadb
ARG OLIVIADB_CREATED=1970-01-01T00:00:00Z
# The labels Red Hat's policy guide names: name, maintainer,
# vendor, version, release, summary, description.
LABEL name="oliviadb/oliviadb-ubi" \
      maintainer="releases@olivia-db.com" \
      vendor="OliviaDB" \
      version="${OLIVIADB_VERSION}" \
      release="${OLIVIADB_RELEASE}" \
      summary="OliviaDB server: network API, agent memory, native protocol" \
      description="OliviaDB server (network API, agent memory, MCP over HTTP, native aggregates) on Red Hat Universal Base Image 10. Credentials and TLS are supplied by reference (OLIVIADB_AUTH=external)." \
      org.opencontainers.image.title="OliviaDB" \
      org.opencontainers.image.created="${OLIVIADB_CREATED}" \
      org.opencontainers.image.url="https://olivia-db.com" \
      org.opencontainers.image.documentation="https://olivia-db.com/docs/" \
      org.opencontainers.image.vendor="OliviaDB" \
      org.opencontainers.image.source="${OLIVIADB_SOURCE}" \
      org.opencontainers.image.revision="${OLIVIADB_REVISION}" \
      com.olivia-db.build.profile="release" \
      org.opencontainers.image.version="${OLIVIADB_VERSION}" \
      org.opencontainers.image.licenses="Apache-2.0" \
      org.opencontainers.image.base.name="registry.access.redhat.com/ubi10/ubi-minimal"
# Security fixes published since the pinned base image was made (the vulnerability gate,
# tools/image-scan.sh, fails on a finding that has a fixed version).
# `rpm -e --nodeps curl`: only rpm itself lists it (to fetch a package by URL, which the image never does); the image holds no
# tool for fetching.
RUN --mount=type=bind,source=docker/image-sources.sh,target=/image-sources.sh \
    microdnf upgrade -y --setopt=install_weak_deps=0 --nodocs && microdnf clean all \
 && rpm -e --nodeps curl \
 && mkdir -p /data /licenses \
 && sh /image-sources.sh rpm > /licenses/SOURCES.txt \
 && chgrp 0 /data && chmod 0775 /data
COPY --from=tini /tini /usr/bin/tini
COPY --from=tini /tini.copyright /licenses/tini.copyright
COPY --from=build /out/ /usr/local/bin/
COPY docker/entrypoint.sh /usr/local/bin/oliviadb-entrypoint
# The licence texts of the product and of the open source software in it.
COPY LICENSE LICENSE.md NOTICE THIRD_PARTY.md THIRD_PARTY_LICENSES.txt /licenses/
COPY --from=build /oliviadb-revision /etc/oliviadb-revision
COPY --from=build /notices/ /licenses/
ENV OLIVIADB_AUTH=external OLIVIADB_DEMO=0 OLIVIADB_SQL=0 OLIVIADB_NATIVE=0 HOME=/data
# 65532 with group 0: any other user id of group 0 (OpenShift's restricted-v2) works as well.
USER 65532:0
WORKDIR /data
VOLUME ["/data"]
EXPOSE 8443 7655
HEALTHCHECK --interval=10s --timeout=3s --start-period=30s --retries=3 \
  CMD ["/usr/local/bin/oliviadb-entrypoint", "--health"]
ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/oliviadb-entrypoint"]
