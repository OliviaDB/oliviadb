# SPDX-License-Identifier: Apache-2.0
# OliviaDB image on Red Hat Universal Base Image 10 (docs/openshift-certification.md): the build
# the Red Hat container certification asks for (a UBI base, a non-root user, the labels name,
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

FROM registry.access.redhat.com/ubi10/ubi@sha256:9eb2c13b59afb3323196fce465fdb9a5c36234f6de3cf3c687798f16fe995184 AS build
# The toolchain of rust-toolchain.toml, from rustup.
ARG RUST_TOOLCHAIN=1.100.1
RUN dnf install -y --setopt=install_weak_deps=0 gcc gcc-c++ make cmake perl-FindBin perl-IPC-Cmd curl-minimal ca-certificates \
 && dnf clean all \
 && curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain "$RUST_TOOLCHAIN"
ENV PATH=/root/.cargo/bin:$PATH
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/root/.cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p oliviadb-server -p oliviadb-ops -p oliviadb-sql -p oliviadb-mcp --features oliviadb-server/models,oliviadb-mcp/models \
 && mkdir -p /out \
 && cp target/release/oliviadb-server target/release/oliviadb target/release/oliviadb-sql-server target/release/oliviadb-mcp /out/

# The static tini, only to be copied (UBI has no tini package).
FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0 AS tini
RUN apt-get update && apt-get install -y --no-install-recommends tini && cp /usr/bin/tini-static /tini

FROM registry.access.redhat.com/ubi10/ubi-minimal@sha256:e4afdd8e55559329964e4935c83bfe0dafe65dd3ece550c4e5f531127b6c31ae
ARG OLIVIADB_REVISION=unknown
ARG OLIVIADB_VERSION=dev
ARG OLIVIADB_RELEASE=1
ARG OLIVIADB_SOURCE=https://github.com/OliviaDB/oliviadb
ARG OLIVIADB_CREATED=1970-01-01T00:00:00Z
# The labels Red Hat's policy guide names (docs/openshift-certification.md): name, maintainer,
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
      org.opencontainers.image.version="${OLIVIADB_VERSION}" \
      org.opencontainers.image.licenses="Apache-2.0" \
      org.opencontainers.image.base.name="registry.access.redhat.com/ubi10/ubi-minimal"
# Security fixes published since the pinned base image was made (the vulnerability gate,
# tools/image-scan.sh, fails on a finding that has a fixed version).
# `rpm -e --nodeps curl`: only rpm itself lists it (to fetch a package by URL, which the image never does); the image holds no
# tool for fetching.
RUN microdnf upgrade -y --setopt=install_weak_deps=0 --nodocs && microdnf clean all \
 && rpm -e --nodeps curl \
 && mkdir -p /data /licenses \
 && chgrp 0 /data && chmod 0775 /data
COPY --from=tini /tini /usr/bin/tini
COPY --from=build /out/ /usr/local/bin/
COPY docker/entrypoint.sh /usr/local/bin/oliviadb-entrypoint
# The licence texts of the product and of the open source software in it.
COPY LICENSE LICENSE.md NOTICE THIRD_PARTY.md /licenses/
ENV OLIVIADB_AUTH=external OLIVIADB_DEMO=0 OLIVIADB_SQL=0 OLIVIADB_NATIVE=0 HOME=/data
# 65532 with group 0: any other user id of group 0 (OpenShift's restricted-v2) works as well.
USER 65532:0
WORKDIR /data
VOLUME ["/data"]
EXPOSE 8443 7655
HEALTHCHECK --interval=10s --timeout=3s --start-period=30s --retries=3 \
  CMD ["/usr/local/bin/oliviadb-entrypoint", "--health"]
ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/oliviadb-entrypoint"]
