# SPDX-License-Identifier: Apache-2.0
# OliviaDB core image (docs/docker.md): the network API with agent memory, native aggregates,
# the console and MCP over HTTP (oliviadb-server), the SQL projection of the synthetic demo bank
# (oliviadb-sql-server), the stdio MCP server (oliviadb-mcp) and the oliviadb command, non-root. The enterprise image (repository
# oliviadb-enterprise) adds the replica's databases under agent PSBs and high availability.
#
#   docker build -f docker/Dockerfile -t oliviadb:dev \
#     --build-arg OLIVIADB_REVISION="$(git rev-parse HEAD)$(git diff --quiet HEAD || echo -dirty)" .
#   docker run -p 8443:8443 -p 5432:5432 -v oliviadb-data:/data --read-only --tmpfs /tmp \
#     --cap-drop ALL --security-opt no-new-privileges oliviadb:dev
#
# Provenance (docs/docker.md, "Verify an image"): the OCI labels name the source repository
# and the commit built (OLIVIADB_REVISION; "unknown" when the build was not told, and a
# "-dirty" suffix for a working tree with changes); CI builds also attach a SLSA provenance
# and an SBOM attestation (release.yml).

# rust:1.100-trixie, pinned by digest (Dependabot keeps tag and digest current).
FROM rust:1.100-trixie@sha256:6dcfb310c01d394058c01a3ab1ce8aea6a6c2b837ec4a8d0ce388251d7abcfc5 AS build
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p oliviadb-server -p oliviadb-ops -p oliviadb-sql -p oliviadb-mcp --features oliviadb-server/models,oliviadb-mcp/models \
 && mkdir -p /out \
 && cp target/release/oliviadb-server target/release/oliviadb target/release/oliviadb-sql-server target/release/oliviadb-mcp /out/

# debian:trixie-slim, pinned by digest (Dependabot keeps tag and digest current).
FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0
ARG OLIVIADB_REVISION=unknown
ARG OLIVIADB_VERSION=dev
ARG OLIVIADB_SOURCE=https://github.com/OliviaDB/oliviadb
LABEL org.opencontainers.image.title="OliviaDB" \
      org.opencontainers.image.description="OliviaDB server: network API, agent memory, SQL projection" \
      org.opencontainers.image.source="${OLIVIADB_SOURCE}" \
      org.opencontainers.image.revision="${OLIVIADB_REVISION}" \
      org.opencontainers.image.version="${OLIVIADB_VERSION}" \
      org.opencontainers.image.licenses="Apache-2.0" \
      org.opencontainers.image.base.name="docker.io/library/debian:trixie-slim" \
      io.modelcontextprotocol.server.name="io.github.OliviaDB/oliviadb"
# Only Debian main packages: certificates, openssl (the self-signed certificate at first
# start), tini (signals and zombies). No curl: the health check is `oliviadb-server --health`.
# docker/packages.txt lists what the image may hold; tools/docker-test.sh checks it, and that
# the image has no curl, wget, ssh or compiler.
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates openssl tini \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10001 --home-dir /data --shell /usr/sbin/nologin oliviadb \
 && mkdir -p /data && chown oliviadb:oliviadb /data \
 && find / -xdev -type f -perm /6000 -exec chmod ug-s {} + \
 && printf '%s\n' "${OLIVIADB_REVISION}" > /etc/oliviadb-revision
COPY --from=build /out/ /usr/local/bin/
COPY docker/entrypoint.sh /usr/local/bin/oliviadb-entrypoint
COPY LICENSE LICENSE.md NOTICE THIRD_PARTY.md /usr/share/doc/oliviadb/
USER 10001:10001
WORKDIR /data
VOLUME ["/data"]
# 8443: HTTPS (network API, /console, /mcp); 5432: the SQL projection (PostgreSQL wire);
# 7655: the native protocol (OLIVIADB_NATIVE=1). The built-in models' weights are not in the
# image: mount them at a directory named by OLIVIADB_MODELS (docs/models.md).
EXPOSE 8443 5432 7655
HEALTHCHECK --interval=10s --timeout=3s --start-period=30s --retries=3 \
  CMD ["/usr/local/bin/oliviadb-entrypoint", "--health"]
ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/oliviadb-entrypoint"]
