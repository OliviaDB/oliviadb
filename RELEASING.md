<!-- SPDX-License-Identifier: Apache-2.0 -->
# Releasing the core

A release is a tag `vX.Y.Z` on `main`. Pushing the tag runs `.github/workflows/release.yml`. Its first job
(`ci-green`) waits until a `ci` run of the tagged commit has succeeded, the pull request's or the one on
`main` (the same commit: `main` is fast-forwarded to the pull request's head), and ends the release when
all of its runs ended without a success. The four client repositories wait for the run on `main`.

**The order of the five releases.** Code that `oliviadb codegen` X.Y.Z writes names version X.Y.Z of the Rust
crate and of the Java runtime, so those must be installable when users get the server, or as soon after
as the workflows allow:

1. **Rust first**, before the core tag: its crates need nothing from the core release. Tag
   `oliviadb-rust`, wait until crates.io shows the version.
2. **The core tag.**
3. **Java, JavaScript and Python as soon as the core's `publish` job has ended** (do not wait for the
   images and crates): their packages take the native libraries from the core's GitHub Release
   (`tools/natives.sh`, `tools/embedded_wheels.py`), so they cannot come earlier.
4. Announce (site, Homebrew, listings) only when the packages of all four are on their registries.

It runs:

1. **Binaries** (`binaries`): `oliviadb`, `oliviadb-server`, `oliviadb-sql-server`,
   `oliviadb-lsp`, `oliviadb-mcp` (the stdio MCP server, built without the built-in models) and `liboliviadb_dli` with `oliviadb_dli.h`, one archive per platform:
   Linux x86_64 and aarch64 (glibc), Linux x86_64 and aarch64 static (musl; without
   `liboliviadb_dli`, which glibc hosts cannot load from a musl build), macOS aarch64 and
   x86_64. Both macOS archives are built on Linux runners (`cargo-zigbuild`, zig as the linker;
   no macOS runner is used), checked with `tools/macos/check-macho.sh` (architecture, `@rpath`
   install names, system-only dependencies), then signed with a Developer ID certificate (hardened
   runtime) and notarised with `rcodesign` by `tools/macos/sign-notarize.sh`, and the signatures
   verified. No Apple SDK is used: `tools/macos/framework-stubs.sh` writes link stubs (names only) of the
   Security and CoreFoundation frameworks and libiconv from the symbols the `security-framework-sys` and
   `core-foundation-sys` crates declare, and `tools/macos/shim/` declares the one CommonCrypto function
   mimalloc calls. The tools are pinned by version and SHA-256 in `tools/macos/cross-tools.sh`; the
   secrets are `MACOS_CERT_P12`, `MACOS_CERT_PASSWORD`, `APPLE_API_KEY_P8` and the variables
   `APPLE_API_KEY_ID`, `APPLE_API_ISSUER_ID`. The secrets are kept in the environment `release-signing`
   (deployment from tags `v*.*.*` and, for the dry run, `main`). A public release without them fails.
   Programs keep their symbol tables and lose only debug info; `tools/check-symbols.sh` fails the
   release otherwise (zig's linker would strip everything, so `tools/linux/build.sh` strips after
   the link).
2. **GitHub Release** (`publish`): the archives, their SHA-256 checksums and an SPDX SBOM (`tools/release-sbom.py`: the dependency graph
   of each archive's binaries from `cargo tree`, the `Cargo.lock` checksums and the SHA-256 of each binary,
   not a scan of the source tree),
   with the version's `CHANGELOG.md` section as the notes. Once the repository is public, also
   a keyless (Sigstore) signature of `SHA256SUMS` and GitHub build provenance attestations of
   the archives, and SLSA Build Level 3 provenance (`provenance`: the generic generator of
   `slsa-framework/slsa-github-generator`, referenced by its release tag `v2.1.0` because the
   generator and `slsa-verifier` accept only a tag; the file `oliviadb-<tag>.intoto.jsonl` is
   attached to the release). Verify an archive after downloading it and the provenance file:
   `slsa-verifier verify-artifact oliviadb-<tag>-<target>.tar.gz --provenance-path oliviadb-<tag>.intoto.jsonl
   --source-uri github.com/OliviaDB/oliviadb --source-tag <tag>` (see docs/run.md).
3. **Image** (`image`, `image-merge`): `docker/Dockerfile` built natively for linux/amd64
   (`ubuntu-24.04`) and linux/arm64 (`ubuntu-24.04-arm`), each platform image with its
   provenance (`mode=max`) and SBOM attestations, pushed by digest; then one multi-arch manifest
   per tag (`X.Y.Z` and `X.Y`). The same jobs build a second image, `oliviadb-mcp`
   (`docker/mcp.Dockerfile`: the stdio MCP server alone, with the label
   `io.modelcontextprotocol.server.name` that the MCP registry checks), to `ghcr.io/oliviadb/oliviadb-mcp`
   (and Docker Hub under the same variable). `server.json` at the root is the manifest for the
   registry; its `version` and the tag of its package identifier move with the workspace version
   (a test checks it). Publishing it (`mcp-publisher`) is the owner's step, after the image of the release exists.
   * Always on `ghcr.io/oliviadb/oliviadb`, with the workflow's `GITHUB_TOKEN`.
   * On Docker Hub, `docker.io/oliviadb/oliviadb`, only when the repository variable
     `OLIVIADB_DOCKERHUB_PUBLISH` is `true`. The login uses the repository secrets
     `DOCKERHUB_USERNAME` and `DOCKERHUB_TOKEN` (a Docker Hub access token with read and write
     scope on the `oliviadb` namespace). Without the variable the Docker Hub steps are skipped.

4. **Crates** (`crates`): the crates `oliviadb-embedded` is built from (`oliviadb-observe`, `-core`, `-memory`,
   `-schema`, `-shm`, `-backfill`, `-models`, `-mcp`, `-engine-dli`, `-dli-serve`, `-dli-view`, `-ops`, `-sql`,
   `-server`) and then `oliviadb-embedded`, to crates.io in that order, by trusted publishing, only when the
   repository variable `OLIVIADB_CRATES_PUBLISH` is `true`. The owner configures trusted publishing on
   crates.io for each crate first (a crate has to exist before that: the first version of each is published
   by hand with `cargo publish -p NAME`, in the order above). CI's `crates-package` job runs `cargo publish
   --dry-run` on the same set on every change, so a dependency that would not resolve is found before the tag.
   A crate whose version crates.io already has is skipped and a 5xx answer is retried, so when the job fails
   part way, run the `release` workflow by hand on the tag (Actions, Run workflow, "Use workflow from" the
   tag, or `gh workflow run release.yml --ref v0.6.0`): only the `crates` job runs, on the tag's sources,
   and publishes what is missing. A run on a branch is refused.
   The DL/I engine crate is `oliviadb-engine-dli` (directory `open/crates/oliviadb-dli`, library name `oliviadb_dli`): the
   crates.io name `oliviadb-dli` is the Rust DL/I client's (repository `OliviaDB/oliviadb-rust`) and must never be published from here;
   `tools/check-open-deps.sh` fails on an open crate with that name.

5. **Helm chart** (`chart`, after `image-merge`): checks that `version` and `appVersion` in
   `deploy/helm/oliviadb/Chart.yaml` match the tag and packages the chart
   (`tools/chart-release-check.sh`), pushes the packaged chart to `oci://ghcr.io/oliviadb/charts`
   (`ghcr.io/oliviadb/charts/oliviadb:<X.Y.Z>`) with `GITHUB_TOKEN`, signs the pushed digest
   keylessly with Sigstore (`cosign`, public repositories only), and pushes
   `deploy/helm/artifacthub-repo.yml` to `ghcr.io/oliviadb/charts/oliviadb:artifacthub.io` when
   the repository variable `OLIVIADB_ARTIFACTHUB_CHART_REPOSITORY_ID` is set.

The arm64 runner (`ubuntu-24.04-arm`) is available to public repositories; the release
workflow is meant to run once the repository is public.

## Steps

**Security fixes.** Before the tag, every advisory of the release exists as a draft on GitHub, with
packages named as in their registries (Maven, PyPI, npm, crates.io, the images) and the affected and
fixed ranges. The advisory ids and the full Security paragraph of `CHANGELOG.md` are held back while
the pull request runs. When its checks are green, directly before the merge and the tag, they are
committed on top: that commit is the tagged one, so the documentation of the version shows the final
text. The `ci-green` job of `release.yml` (`tools/release-ci-green.sh`) takes the parent's result only
when the tagged commit has exactly one parent, `git diff --name-only` between the two is exactly
`CHANGELOG.md`, and the parent's run has finished with success; in every other case the commit needs a
run of its own, and the job says which of the two it used. Before pushing that commit, run
`mkdocs build --strict`, `typos` and the banned-text check on it; after the release, the `notes` step of
the release smoke test compares it with the release body. The text of the pull request stays neutral.
In the same minute as the GitHub Release: publish the advisories. The milestone is closed at step 3, before the tag, not
after the release. The `maven-central` job asks Maven Central with a new query string at every try,
because its CDN keeps the 404 of an early request.

1. `./check.sh` green on `main`, and the acceptance gates (the reference replay) passed.
2. Move the `[Unreleased]` section of `CHANGELOG.md` to `[X.Y.Z] - YYYY-MM-DD`; the release
   notes are taken from it.
3. Set the version in the workspace `Cargo.toml` (`[workspace.package] version`) **and** the `version = "X.Y.Z"` of
   the path dependencies of the published crates (`grep -rn 'version = "OLD"' open/crates/*/Cargo.toml`;
   `tools/check-open-deps.sh` and `cargo` refuse a mismatch), refresh `Cargo.lock`, and set `version` and
   `appVersion` in `deploy/helm/oliviadb/Chart.yaml` to `X.Y.Z` (`tools/chart-release-check.sh` in `check.sh`
   and the `chart` release job fail on a mismatch). Review the editions table
   ("What each edition has", pricing and contact in `docs/enterprise.md`, and the editions page of the site),
   then bump `<!-- editions-reviewed: X.Y.Z -->` in `docs/enterprise.md`; `tools/check_editions_reviewed.py`
   (in `check.sh` and in the release workflow) fails a release whose marker is older. Regenerate the status
   page: close the release's milestone, check that the next ones say what they bring, then run
   `python3 tools/status.py --update` (latest release, releases and roadmap from `CHANGELOG.md` and the
   milestones); update its "What you can use today" table when the release moved an area; `tools/status.py`
   (in `check.sh` and in the release workflow) fails a release the page was not regenerated for.
   Regenerate the two language parity pages from the clients being released (CI runs these checks with
   `OLIVIADB_PARITY_OFFLINE=1`, so only this step compares the pages with the clients): with the four client
   repositories at the release commits, `OLIVIADB_REPOS_REF=REF python3 tools/sdk_parity.py --write` and
   `OLIVIADB_REPOS_REF=REF python3 tools/api_parity.py --write` (`CONTRIBUTING.md` says where the clones
   are looked for).
   Review the three agent skills (`skills/*/SKILL.md`) against the release's `CHANGELOG.md` section:
   add what an agent now needs to know, remove what stopped being true, and keep them inside their
   line budgets (`tools/check_skills.py`, in `check.sh`, also checks that every command, flag, MCP tool,
   configuration key and variable they name exists). Commit (`git commit -s`).
   The upgrade test starts from the oldest release of every supported line (`docs/support-policy.md`):
   CI's `upgrade-lines` job derives the lines from the dates in `CHANGELOG.md` (`tools/supported_lines.py`;
   `python3 tools/supported_lines.py --text` lists them), so a new minor release adds its line and an old line
   leaves three months after its successor's first release, with nothing to edit; the one exception is the
   pre-policy `--extra 0.5.0` of the job, to remove when the 0.7 line ships. Before tagging, run each
   one against the build (`sh tools/upgrade-test/new-dir.sh target DIR`, then
   `bash tools/upgrade-test/upgrade.sh FROM DIR WORKDIR` for every `from` in `python3 tools/supported_lines.py`),
   and when a release raises the format level (`FORMAT` in `open/crates/oliviadb-memory/src/format.rs`) the test
   exercises the upgrade step from the lines below that level.
   Then run `python3 tools/build_plugins.py` (the plugin packages carry the version; `check.sh` fails until
   they are rewritten). After the release is public, set `CATALOG_COMMIT` there to the release tag's commit
   in the public repository for the Docker MCP catalogue entry.
4. `git tag -s vX.Y.Z -m "OliviaDB X.Y.Z"` and `git push origin vX.Y.Z`.
5. Watch the workflow. Then check: the Release has every archive, `SHA256SUMS` and the SBOM;
   `docker buildx imagetools inspect ghcr.io/oliviadb/oliviadb:X.Y.Z` lists both platforms (and
   the same on `docker.io/oliviadb/oliviadb` when Docker Hub is on);
   `helm show chart oci://ghcr.io/oliviadb/charts/oliviadb --version X.Y.Z` returns the chart and
   `cosign verify ghcr.io/oliviadb/charts/oliviadb:X.Y.Z ...` passes.
6. The Homebrew tap (`OliviaDB/homebrew-tap`, `Formula/oliviadb.rb`): set the four URLs to the new version
   and their `sha256` to the values in the release's `SHA256SUMS`. Check before the push: `brew audit --strict
   --online`, `brew install` and `brew test` of the formula pass (in the `homebrew/brew` image), and the installed
   `oliviadb --version` prints X.Y.Z.

A release's milestone is created with its first issue and closed, with the issues it ships, before the tag.
The documentation of a released version is not edited by hand on `gh-pages`: change the sources and deploy.

## Documentation site and search engines

`docs.yml` publishes each version with mike under `/X.Y.Z/` and the alias `/latest/`. For a
release it is run by the job `docs` of `release.yml`, after `publish` (the GitHub Release), the Java
packages on Maven Central and
`image-merge` (the image tags) have succeeded, not when the tag is pushed: until then, and if the
release fails, `/latest/` keeps the version before. The crates, and the packages the Java, JavaScript
and Python repositories publish after `publish`, may appear a few minutes later. If the job did not
run or failed and the release is complete, run `gh workflow run docs.yml --ref vX.Y.Z` (or re-run
the failed job). The
build sets mike's `canonical_version: latest` (`mkdocs.yml`, `plugins`), so the canonical
links and `sitemap.xml` of every version name `/latest/`. `robots.txt` and `llms.txt` are kept
in `docs-root/` and put at the root of `gh-pages` by the workflow (mike never removes them);
edit them there. `python3 tools/check_docs_site.py <built site>` checks all of it (CI runs it).
A version published before this setting has canonical links to itself; redeploy it with
`mike deploy --push --update-aliases X.Y.Z` from that tag to fix it.

## Docker Hub, once

Done by the owner, not by the workflow:

1. Create the `oliviadb` namespace (organization) on Docker Hub and the repository
   `oliviadb/oliviadb` (public).
2. Create an access token for the namespace (read, write).
3. On `OliviaDB/oliviadb`: secrets `DOCKERHUB_USERNAME`, `DOCKERHUB_TOKEN`; variable
   `OLIVIADB_DOCKERHUB_PUBLISH=true`.
