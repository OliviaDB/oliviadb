# SPDX-License-Identifier: Apache-2.0
# The source archive published next to the images: the sources of their GPL and LGPL packages,
# as the SOURCES.txt files of the images list them. Never run, only copied from. The build
# context holds source-fetch.py and lists/ (release.yml, job sources):
#
#   docker build -f docker/sources.Dockerfile --build-arg KIND=deb -t sources CONTEXT
#   id=$(docker create sources /none) && docker cp "$id:/sources" . && docker rm "$id"

# debian:trixie-slim, pinned by digest (Dependabot keeps tag and digest current).
FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0 AS fetch
ARG KIND
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates python3
COPY source-fetch.py /source-fetch.py
COPY lists /lists
RUN python3 /source-fetch.py "$KIND" /lists /sources

FROM scratch
ARG OLIVIADB_VERSION=dev
ARG OLIVIADB_SOURCE=https://github.com/OliviaDB/oliviadb
LABEL org.opencontainers.image.title="OliviaDB sources of GPL and LGPL packages" \
      org.opencontainers.image.source="${OLIVIADB_SOURCE}" \
      org.opencontainers.image.version="${OLIVIADB_VERSION}"
COPY --from=fetch /sources /sources
