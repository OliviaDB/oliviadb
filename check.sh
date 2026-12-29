#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Every check of the core repository, as CI and the acceptance of a branch run them:
# build, the workspace's tests, rustfmt, clippy, third-party licences, the DL/I citation
# lint, the API parity of engine, C ABI and bindings, the pinned spec/ copy, and that no open crate depends on anything outside open/.
#
#   ./check.sh               # all of it
#   ./check.sh --docker      # also build the core and native images and test them
#                            # (tools/docker-test.sh, tools/monitoring-test.sh, tools/native-test.sh)
set -eu
cd "$(dirname "$0")"
step() { printf '\n== %s\n' "$*"; }
step "REUSE compliance"
if command -v reuse >/dev/null 2>&1; then reuse lint
elif command -v uvx >/dev/null 2>&1; then uvx --from 'reuse[charset-normalizer]' reuse lint
else echo "reuse not installed: skipped here (CI runs it)"; fi
step rustfmt
cargo fmt --all --check
step build
cargo build --release --workspace --locked
step "schemas of the docs, the README and the skills pass the built binary's schema check"
python3 tools/check_doc_schemas_test.py
python3 tools/check_doc_schemas.py
step tests
# The test binaries are linked without thin LTO and with parallel code generation: with the
# release profile's lto = "thin" and codegen-units = 1 each of the ~250 integration test binaries
# re-optimises the whole server (for one binary: 23.5 s, 81 s of CPU and 2.0 GB of memory, against
# 2.9 s, 13 s and 0.64 GB with this setting). Tests run the same code; the shipped binaries and the
# libraries built in the step above keep the release profile.
CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
  cargo test --release --workspace --locked --no-fail-fast
step "test hooks (cargo feature test-hooks)"
# Not in the workspace build or the images: their tests are built with the feature on, their absence
# is tested by the default build's tests/test_hooks_absent.rs.
CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
  cargo test --release --locked -p oliviadb-server --features test-hooks --test test_hooks
CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
  cargo test --release --locked -p oliviadb-server --features test-hooks --lib -- test_hooks
step clippy
cargo clippy --release --workspace --all-targets --locked -- -D warnings
cargo clippy --release -p oliviadb-server --features test-hooks --all-targets --locked -- -D warnings
cargo clippy --release -p oliviadb-mcp --features models --all-targets --locked -- -D warnings
step licences
python3 tools/licenses.py --check
python3 tools/notices.py --check
step "crates carry LICENSE and NOTICE"
python3 tools/check-crate-files.py
step "elle workload"
python3 tools/elle/workload_test.py
step "citation lint"
python3 tools/dli-citations.py --stale
python3 tools/dli-matrix.py --check
step "spec pin"
sh tools/check-spec-pin.sh
step "macOS signing script"
sh tools/macos/test-sign-notarize.sh
sh tools/macos/test-check-entitlements.sh
step "API parity (engine, C ABI, bindings, typed SDKs)"
python3 tools/api_parity_test.py
python3 tools/network_api_parity_test.py
python3 tools/sdk_parity_test.py
python3 tools/artifacthub_test.py
python3 tools/docs_snippets_test.py
python3 tools/api_parity.py
python3 tools/network_api_parity.py
python3 tools/sdk_parity.py --check  # skipped without the client repositories
python3 spec/conformance/native_frame_vectors.py --check
step "agent skills: budget, names that exist"
python3 tools/check_skills_test.py
python3 tools/supported_lines_test.py
python3 tools/check_skills.py
python3 tools/check_integrations_test.py
python3 tools/check_integrations.py
python3 tools/build_plugins.py --check
step "docs name the current release image"
python3 tools/check_version_refs.py
step "editions table reviewed for this release"
python3 tools/check_editions_reviewed_test.py
python3 tools/check_editions_reviewed.py
step "status page generated for this release"
python3 tools/status_test.py
python3 tools/mkdocs_hooks_test.py
python3 tools/status.py
step "public text has no paperwork"
python3 tools/check_changelog_test.py
python3 tools/check_changelog.py
python3 tools/check_public_text_test.py
python3 tools/check_public_text.py
python3 tools/check_workflow_uses_test.py
python3 tools/check_workflow_uses.py
step "large tracked files"
python3 tools/check_large_files_test.py
python3 tools/dockerfile_toolchain_test.py
python3 tools/check_large_files.py
step "image scan platform"
sh tools/image-scan-test.sh
step "image entrypoint"
python3 tools/docker-entrypoint-test.py
step "new files are durable in their directory"
# Traced with strace, so Linux only; the binaries are the ones the steps above built.
if [ "$(uname -s)" = Linux ] && command -v strace >/dev/null 2>&1; then
  cargo build -q -p oliviadb-ops -p oliviadb-server
  python3 tools/linux/dir-sync-check.py "${CARGO_TARGET_DIR:-target}/debug"
else
  echo "skipped: needs Linux with strace"
fi
step "CardDemo IMS demo scripts"
bash -n tools/carddemo-ims/run.sh
bash -n tools/carddemo-ims/demo.sh
bash -n examples/carddemo/start.sh
python3 tools/carddemo-ims/gen_data_test.py
step "release smoke scripts"
bash tools/release-smoke/selftest.sh
bash tools/release-ci-green-test.sh
step "release sbom"
python3 tools/release-sbom.py --check
step "Helm chart version and package"
sh tools/chart-release-check-test.sh
sh tools/chart-release-check.sh
step "open dependencies"
sh tools/check-open-deps.sh
if [ "${1:-}" = "--docker" ]; then
  step "core, monitoring and native images"
  sh tools/docker-test.sh
  sh tools/monitoring-test.sh
  sh tools/native-test.sh
fi
echo
echo "check.sh: all checks passed"
