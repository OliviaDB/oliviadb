# SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
# The core's native artifacts for the other repositories' CI (image.yml pushes it as
# ghcr.io/<owner>/oliviadb:main-native and :sha-<commit>-native): an image FROM scratch that
# is never run, only copied from (docker create, docker cp). Built for the platform it is
# built on (linux-x86_64 on GitHub's runners; glibc 2.34 or later).
#
#   /oliviadb/bin/oliviadb, oliviadb-lsp, oliviadb-sql-server
#   /oliviadb/lib/liboliviadb_dli.so (the C ABI), liboliviadb_dli_jni.so (its JNI binding)
#   /oliviadb/include/oliviadb_dli.h
#   /oliviadb/LICENSE.md
#
#   docker build -f docker/native.Dockerfile -t oliviadb-native:dev .
#   id=$(docker create oliviadb-native:dev /none) && docker cp "$id:/oliviadb" native && docker rm "$id"

# rust:1.100-trixie, pinned by digest (Dependabot keeps tag and digest current).
FROM rust:1.100-trixie@sha256:6dcfb310c01d394058c01a3ab1ce8aea6a6c2b837ec4a8d0ce388251d7abcfc5 AS build
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p oliviadb-ops -p oliviadb-lsp -p oliviadb-sql -p oliviadb-dli-lib -p oliviadb-dli-jni \
 && mkdir -p /out/oliviadb/bin /out/oliviadb/lib /out/oliviadb/include \
 && cp target/release/oliviadb target/release/oliviadb-lsp target/release/oliviadb-sql-server /out/oliviadb/bin/ \
 && cp target/release/liboliviadb_dli.so target/release/liboliviadb_dli_jni.so /out/oliviadb/lib/ \
 && cp open/crates/oliviadb-dli-ffi/include/oliviadb_dli.h /out/oliviadb/include/ \
 && cp LICENSE.md /out/oliviadb/

FROM scratch
COPY --from=build /out/ /
