# SPDX-License-Identifier: Apache-2.0
# The oliviadb-mcp image: the stdio MCP server (agent memory) alone, non-root, for MCP clients that
# start a server from a container image and for the official MCP registry (server.json at the
# repository root; its package entry is this image).
#
#   docker build -f docker/mcp.Dockerfile -t oliviadb-mcp:dev .
#   docker run -i --rm -v oliviadb-mcp-data:/data oliviadb-mcp:dev
#
# The MCP registry checks the label io.modelcontextprotocol.server.name: its value must be the
# "name" of server.json (modelcontextprotocol/registry, docs "Package types", OCI). The name keeps
# the case of the GitHub organization (OliviaDB): the GitHub OIDC login of the release job grants
# io.github.<repository_owner>/*, and the registry compares the name with it case-sensitively
# (registry v1.8.35, internal/api/handlers/v0/auth/github_oidc.go, internal/auth/jwt.go
# isResourceMatch). The image path of the package stays lower case, as ghcr.io requires.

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
    cargo build --release --locked -p oliviadb-mcp \
 && mkdir -p /out && cp target/release/oliviadb-mcp /out/ \
 && mkdir -p /notices \
 && printf '%s\n' "${OLIVIADB_REVISION}" > /oliviadb-revision \
 && cp "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" /notices/COPYRIGHT-rust-std.html

# debian:trixie-slim, pinned by digest (Dependabot keeps tag and digest current).
FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0
ARG OLIVIADB_VERSION=dev
ARG OLIVIADB_REVISION=unknown
ARG OLIVIADB_SOURCE=https://github.com/OliviaDB/oliviadb
LABEL io.modelcontextprotocol.server.name="io.github.OliviaDB/oliviadb-mcp" \
      org.opencontainers.image.title="OliviaDB MCP server" \
      org.opencontainers.image.description="OliviaDB agent memory as an MCP server on stdio" \
      org.opencontainers.image.source="${OLIVIADB_SOURCE}" \
      org.opencontainers.image.revision="${OLIVIADB_REVISION}" \
      com.olivia-db.build.profile="release" \
      org.opencontainers.image.version="${OLIVIADB_VERSION}" \
      org.opencontainers.image.licenses="Apache-2.0" \
      org.opencontainers.image.base.name="docker.io/library/debian:trixie-slim"
# `apt-get upgrade`: the security fixes Debian has published since the pinned base image was made
# (the vulnerability gate, tools/image-scan.sh, fails on a finding that has a fixed version).
RUN --mount=type=bind,source=docker/image-sources.sh,target=/image-sources.sh \
    apt-get update && apt-get upgrade -y --no-install-recommends && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10001 --home-dir /data --shell /usr/sbin/nologin oliviadb \
 && mkdir -p /data && chown oliviadb:oliviadb /data \
 && mkdir -p /usr/share/doc/oliviadb \
 && sh /image-sources.sh dpkg > /tmp/records \
 && sh /image-sources.sh deb < /tmp/records > /usr/share/doc/oliviadb/SOURCES.txt \
 && rm /tmp/records \
 && find / -xdev -type f -perm /6000 -exec chmod ug-s {} +
COPY --from=build /out/oliviadb-mcp /usr/local/bin/oliviadb-mcp
COPY docker/mcp-entrypoint.sh /usr/local/bin/oliviadb-mcp-entrypoint
COPY LICENSE LICENSE.md NOTICE THIRD_PARTY.md THIRD_PARTY_LICENSES.txt /usr/share/doc/oliviadb/
COPY --from=build /oliviadb-revision /etc/oliviadb-revision
COPY --from=build /notices/ /usr/share/doc/oliviadb/
USER 10001:10001
WORKDIR /data
VOLUME ["/data"]
ENTRYPOINT ["/usr/local/bin/oliviadb-mcp-entrypoint"]
