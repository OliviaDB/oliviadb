<!-- SPDX-License-Identifier: Apache-2.0 -->
# Platforms and languages

What OliviaDB runs on and what it is used from. "Built" means the release builds it for
that platform; "tested" that CI runs the test suites there.

## At a glance

What runs where. **Tested**: CI runs the test suites there; **built**: the release builds it there; CI does not run the test suites on it; **–**: not provided.

| | Linux x86_64 (glibc) | Linux arm64 (glibc) | Linux, musl (x86_64, arm64) | macOS arm64 | macOS x86_64 | Windows |
|---|---|---|---|---|---|---|
| Server and command-line tools | tested | tested | built (static) | built | built | from source, compiled in CI (no archive yet) |
| Container image | `linux/amd64` | `linux/arm64` | – | through Docker's Linux VM | through Docker's Linux VM | through Docker's Linux VM |
| Kubernetes (Helm chart `deploy/helm/oliviadb`) | `linux/amd64` | `linux/arm64` | – | – | – | – |
| OpenShift (restricted-v2 SCC, `image.variant=ubi`) | `linux/amd64` | `linux/arm64` | – | – | – | – |
| DL/I library `liboliviadb_dli` | in the archive | in the archive | – | in the archive | in the archive | – |
| Python wheels with the DL/I library | manylinux | manylinux | – | yes | yes | – |
| Python wheels with the embedded engine (`oliviadb-embedded`) | manylinux | manylinux | – | yes | yes | – |

**Minimum glibc: 2.28** for the Linux glibc archives, the libraries in them and the Python wheels, from
0.6.8: RHEL, Rocky and Alma 8, Debian 10, Ubuntu 20.04, Amazon Linux 2023 and anything newer. A release is
published only when no file of the archives needs a newer glibc and they load on RHEL 9, Ubuntu 22.04,
Debian 12 and Amazon Linux 2023. Releases up to 0.6.7 need glibc 2.38 (Ubuntu 24.04, Debian 13, Fedora 39)
for the server, `oliviadb-mcp`, `oliviadb-sql-server`, the embedded engine and the JNI libraries; there, use
the container image or the static musl archives. No archive contains a machine learning runtime (ONNX or
other), so none sets a higher floor of its own.

The client libraries (Rust, Java, JavaScript, Python) are language packages without native
code, except the DL/I bindings, which load `liboliviadb_dli`: they run where their language
does, against a server on any of the platforms above.

The sections below give the details: archive names, minimum language versions, which
COBOL compilers were used.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, check that our build and deployment targets are
    covered by docs/platforms.md: list our servers' OS, architecture and C library, the
    language versions of our services, and our COBOL compiler; tell me which ones are
    tested, which only built, and which are not provided, with the archive or package to use
    for each.
    ```

## The server and the command-line tools

`oliviadb-server`, `oliviadb` (command line), `oliviadb-sql-server`, `oliviadb-lsp`:

| Operating system | Architecture | C library | Release archive | Tested in CI |
|---|---|---|---|---|
| Linux | x86_64 | glibc | `x86_64-unknown-linux-gnu` | yes |
| Linux | aarch64 | glibc | `aarch64-unknown-linux-gnu` | yes |
| Linux | x86_64 | musl (static binaries) | `x86_64-unknown-linux-musl` | built |
| Linux | aarch64 | musl (static binaries) | `aarch64-unknown-linux-musl` | built |
| macOS | arm64 (Apple silicon) | – | `aarch64-apple-darwin` | built (cross-compiled on Linux; tested on developers' machines) |
| macOS | x86_64 | – | `x86_64-apple-darwin` | built (cross-compiled on Linux; tested on developers' machines) |
| Windows | x86_64 | – | none: no Windows release archive is built; build from source | compiled and linted (cross, every change); test runs being brought up |

* **macOS signing**: from 0.5.0 the macOS binaries and libraries in the release archives carry a
  Developer ID signature with the hardened runtime and are notarised by Apple, so Gatekeeper
  lets them run after a download from a browser (it checks the notarisation online at the
  first start: a bare command-line binary cannot carry a stapled ticket). Earlier releases
  were signed ad hoc only; see [OliviaDB/oliviadb#139](https://github.com/OliviaDB/oliviadb/issues/139).
  The release workflow fails when the signing secrets are missing in this repository, so an
  archive of a release is never unsigned by accident; a build in a private repository or a fork
  may stay unsigned, and then says so (`UNSIGNED.txt` in the archive).
* **macOS builds on Linux**: both macOS archives are built on `ubuntu-24.04` runners with
  `cargo-zigbuild` (zig as the linker, using the libSystem stubs zig ships), and signed and
  notarised there with `rcodesign` (apple-codesign); no macOS runner is needed for a release
  (`tools/macos/`; [OliviaDB/oliviadb#372](https://github.com/OliviaDB/oliviadb/issues/372)).
  The macOS tests run in the optional `macos-test` workflow (weekly and by hand), which gates
  nothing.
* **Container image** `ghcr.io/oliviadb/oliviadb` (also `docker.io/oliviadb/oliviadb`):
  `linux/amd64` and `linux/arm64`, Debian trixie slim, non-root ([the container image](docker.md)). Two more variants with the same platforms:
  `oliviadb-minimal` (distroless) and `oliviadb-ubi` (Red Hat UBI 10, for OpenShift); the chart
  selects one with `image.variant` ([Kubernetes and OpenShift](kubernetes.md)).
* **Windows**: the workspace compiles (CI cross-compiles every crate and test for
  `x86_64-pc-windows-gnu` and lints it). The `test-windows` job runs the workspace tests
  natively with MSVC, including the store lock, recovery and the C ABI against the DLL, and
  must pass like every other job. No Windows release archive is built.
  What needs Unix is refused there, naming it:
  `native_socket` and `dli.programs.unix` in the server's configuration (use
  `native_listen`), the DL/I library's local call path (shared memory and a Unix socket: use
  the TCP client), and randomizing libraries (`--randomizer`, `randomizers`: loaded with
  dlopen).
* **From source**: Rust 1.99 or later (`rust-version` of the workspace; the release uses the
  version pinned in `rust-toolchain.toml`).
* **High availability** (a primary and a standby) is part of OliviaDB Enterprise
  ([high availability](ha.md)).
* **Distributed** (scale-out across nodes, ACID across ranges, failover) is in development for
  OliviaDB Enterprise ([multi-Raft plan](multi-raft.md)). The single-node engine stays
  Apache-2.0.

## Client libraries

| Language | Package | Minimum version | HTTP | Native protocol | DL/I binding |
|---|---|---|---|---|---|
| Rust | `oliviadb` (crates.io) | Rust 1.88 | `oliviadb::Client` | `oliviadb::native::Native` | `oliviadb-dli` |
| Java | `com.olivia-db:oliviadb-client` (Maven Central) | Java 17 | `OliviaDbClient` (memory, state) | `NativeClient` | `com.olivia-db:oliviadb-dli` |
| JavaScript / TypeScript | `@olivia-db/client` (npm) | Node.js 22.18; HTTP also in browsers and other runtimes with `fetch` | `OliviaDbClient` (memory, state) | `@olivia-db/client/native` (Node.js) | – |
| Python | `oliviadb` (PyPI) | Python 3.10 | `OliviaDbClient` (memory, state) | `oliviadb.native.NativeClient` | `oliviadb-dli` |

The typed clients read and write aggregates over the native protocol (recommended) or HTTP in
all four languages; without generated code, and from any other language, there is HTTP and JSON
([network API](network-api.md)). Python has adapters for agent frameworks, TypeScript and Java a
few of their own ([framework adapters](framework-adapters.md)), and the server has a
Mem0-compatible API. Typed models and queries are generated for all four languages
([typed clients](typed-clients.md)). Editors: a language server for the schema language
([editors](editors.md)).

## DL/I programs

| | |
|---|---|
| Library | `liboliviadb_dli` (shared and static) with `oliviadb_dli.h`, C ABI version 23, in the Linux glibc and macOS release archives ([embedding the DL/I layer](integration.md)) |
| Entry points | `CBLTDLI`, `AIBTDLI`, `CEETDLI`, `ASMTDLI`, `PLITDLI`, and `oliviadb_call`; variadic, with fixed-argument twins for callers on Apple arm64 |
| COBOL | GnuCOBOL: 3.1.2 (Ubuntu 24.04, in CI) and 3.2 (macOS arm64); the quick start's program is built with `cobc -x` and run in CI ([DL/I quick start](dli-quickstart.md)) |
| C | any C99 compiler (the C examples are built with the system `cc`) |
| Rust, Java, Python | the bindings above; Java through `liboliviadb_dli_jni` bundled in the jar, Python wheels for manylinux x86_64 and aarch64 and macOS arm64 and x86_64 carrying the library |
| Modes | in process (the program opens the store) or client mode (calls sent to an `oliviadb-server`) |

Other COBOL compilers that call `CBLTDLI` through the platform's C calling convention should
work the same way; none other is tested yet.

## Protocols

The native binary protocol (typed clients, for services) and MCP (for AI agents) first; then
DL/I; then the PostgreSQL wire protocol (SQL projection) and HTTP/JSON; then the Redis-protocol
facade and the Mem0-compatible routes: [protocols](protocols.md).
