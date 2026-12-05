# SPDX-License-Identifier: Apache-2.0
# The DL/I client of tools/docker-test.sh: liboliviadb_dli and hdam.c built on the image's
# build base, in a Debian image like the server's. Test only; not published.
FROM rust:1.100-trixie@sha256:6dcfb310c01d394058c01a3ab1ce8aea6a6c2b837ec4a8d0ce388251d7abcfc5 AS build
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p oliviadb-dli-lib \
 && mkdir -p /opt/dli \
 && cp target/release/liboliviadb_dli.so /opt/dli/ \
 && cc -o /opt/dli/hdam tools/docker-dli/hdam.c -I open/crates/oliviadb-dli-ffi/include -L/opt/dli -loliviadb_dli -Wl,-rpath,/opt/dli

FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0
COPY --from=build /opt/dli/ /opt/dli/
ENTRYPOINT ["/opt/dli/hdam"]
