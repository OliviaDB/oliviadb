# SPDX-License-Identifier: Apache-2.0
# The core's native artifacts for the other repositories' CI (image.yml pushes it as
# ghcr.io/<owner>/oliviadb:main-native and :sha-<commit>-native): an image FROM scratch that
# is never run, only copied from (docker create, docker cp). Built for the platform it is
# built on (linux-x86_64 on GitHub's runners; glibc 2.34 or later).
#
#   /oliviadb/bin/oliviadb, oliviadb-lsp, oliviadb-sql-server
#   /oliviadb/lib/liboliviadb_dli.so (the C ABI), liboliviadb_dli_jni.so (its JNI binding)
#   /oliviadb/lib/liboliviadb_embedded_ffi.so (the embedded aggregates, C ABI), liboliviadb_embedded_jni.so (Java),
#   liboliviadb_embedded_node.so (the N-API addon of the JavaScript SDK; copy it as embedded.node)
#   liboliviadb_dli_node.so (the N-API addon of @olivia-db/dli; copy it as dli.node)
#   /oliviadb/include/oliviadb_dli.h, oliviadb_embedded.h
#   /oliviadb/LICENSE, LICENSE.md, NOTICE
#   /oliviadb/THIRD_PARTY.md, THIRD_PARTY_LICENSES.txt, COPYRIGHT-rust-std.html (licence texts)
#
#   docker build -f docker/native.Dockerfile -t oliviadb-native:dev .
#   id=$(docker create oliviadb-native:dev /none) && docker cp "$id:/oliviadb" native && docker rm "$id"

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
    cargo build --release --locked -p oliviadb-ops -p oliviadb-lsp -p oliviadb-sql -p oliviadb-dli-lib -p oliviadb-dli-jni \
    -p oliviadb-embedded-ffi -p oliviadb-embedded-jni -p oliviadb-embedded-node -p oliviadb-dli-node \
 && mkdir -p /out/oliviadb/bin /out/oliviadb/lib /out/oliviadb/include \
 && cp target/release/oliviadb target/release/oliviadb-lsp target/release/oliviadb-sql-server /out/oliviadb/bin/ \
 && cp target/release/liboliviadb_dli.so target/release/liboliviadb_dli_jni.so \
    target/release/liboliviadb_embedded_ffi.so target/release/liboliviadb_embedded_jni.so target/release/liboliviadb_embedded_node.so \
    target/release/liboliviadb_dli_node.so /out/oliviadb/lib/ \
 && cp open/crates/oliviadb-dli-ffi/include/oliviadb_dli.h open/crates/oliviadb-embedded-ffi/include/oliviadb_embedded.h /out/oliviadb/include/ \
 && cp LICENSE LICENSE.md NOTICE THIRD_PARTY.md THIRD_PARTY_LICENSES.txt /out/oliviadb/ \
 && cp "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" /out/oliviadb/COPYRIGHT-rust-std.html

FROM scratch
COPY --from=build /out/ /
