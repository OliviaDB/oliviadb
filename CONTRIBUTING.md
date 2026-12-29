# Contributing to OliviaDB

Thank you for helping. This page says how to build, what a change must pass, and how
contributions are licensed.

## Build and test

Requirements: Rust (the version in `rust-toolchain.toml`; the minimum supported version is
`rust-version` in `Cargo.toml`), Docker for the image tests, Python 3 for the lint scripts.

```sh
cargo build --release
cargo test --release --workspace
./check.sh                 # everything CI runs on a pull request
./check.sh --docker        # and the core, monitoring and native images' tests
```

`check.sh` checks rustfmt, builds, runs the workspace's tests, clippy with warnings as errors, the
third-party licence check (`tools/licenses.py`), the DL/I citation lint
(`tools/dli-citations.py`), the pinned `spec/` copy (`tools/check-spec-pin.sh`) and that no
open crate depends on anything outside `open/`. CI adds `cargo deny
check` (`deny.toml`), `typos` (`_typos.toml`), the MSRV build, documentation builds and
the workflow linters (actionlint, zizmor).

The cross-repository parity checks (`tools/api_parity.py`, `tools/network_api_parity.py`,
`tools/sdk_parity.py`, `tools/check_integrations.py`) look for sibling clones of the four client
repositories (`oliviadb-python`, `oliviadb-java`, `oliviadb-js`, `oliviadb-rust`) next to the
core checkout, or under `OLIVIADB_REPOS` (at ref `OLIVIADB_REPOS_REF`, default `origin/main`).
When those clones are absent—or when `OLIVIADB_PARITY_OFFLINE=1` is set—the language columns are
skipped while the core checks still run; set `OLIVIADB_REQUIRE_CLIENTS=1` to fail if any client
repository is missing. `tools/check-spec-pin.sh` checks `spec/` against `../oliviadb-spec`
(`OLIVIADB_SPEC`) or fetches the pinned commit from GitHub; set `OLIVIADB_SPEC_OFFLINE=1` to
check `spec/` against `spec.pin` without network access.

The other repositories' CI uses three images that `image.yml` pushes to GHCR from main
(`ghcr.io/oliviadb/oliviadb`): `main` (the server image), `main-native` (the programs,
`liboliviadb_dli` with its JNI binding and header: `docker/native.Dockerfile`) and `main-src`
(a git bundle of main, for repositories that build on the core's source at a pinned
commit), each also tagged `sha-<commit>`.

## What a change needs

* **A test that fails before it and passes after it.** Tests wait for observable state,
  never for a fixed time.
* **Expected values from outside OliviaDB**: public documentation (cite the manual and
  section in the comment for every DL/I rule; the citation lint enforces it), PostgreSQL's
  behaviour, or a published paper or specification. Two OliviaDB paths agreeing prove nothing.
* **No papering over**: an unsupported case fails loudly with an error that names it.
* `cargo fmt`, clippy clean, documentation updated (`docs/`) where behaviour changes, and a
  line in `CHANGELOG.md` under "Unreleased" for a user-visible change.
* No code, macros or copybooks of licensed products, and no data of customers.

## Commits and pull requests

* Sign off every commit (`git commit -s`, the Developer Certificate of Origin); CI checks it.
* Contributions are accepted under the Contributor License Agreement in [`CLA.md`](CLA.md).
* Pull request titles follow Conventional Commits (`feat:`, `fix:`, `docs:`, ...); the
  template asks what changed, why, and how it was tested.
* Keep changes small and focused; one concern per pull request.

## Where things are

The README's table maps directories to what they hold and their licences;
[`docs/status.md`](docs/status.md) lists what works and what is open. Report security issues
as [`SECURITY.md`](SECURITY.md) says, never in a public issue. Everyone taking part follows
the [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md).
