<!-- SPDX-License-Identifier: Apache-2.0 -->
# Releasing the core

A release is a tag `vX.Y.Z` on `main`. Pushing the tag runs `.github/workflows/release.yml`:

1. **Binaries** (`binaries`): `oliviadb`, `oliviadb-server`, `oliviadb-sql-server`,
   `oliviadb-lsp` and `liboliviadb_dli` with `oliviadb_dli.h`, one archive per platform:
   Linux x86_64 and aarch64 (glibc), Linux x86_64 and aarch64 static (musl; without
   `liboliviadb_dli`, which glibc hosts cannot load from a musl build), macOS aarch64 and
   x86_64.
2. **GitHub Release** (`publish`): the archives, their SHA-256 checksums and an SPDX SBOM,
   with the version's `CHANGELOG.md` section as the notes. Once the repository is public, also
   a keyless (Sigstore) signature of `SHA256SUMS` and GitHub build provenance attestations of
   the archives.
3. **Image** (`image`, `image-merge`): `docker/Dockerfile` built natively for linux/amd64
   (`ubuntu-24.04`) and linux/arm64 (`ubuntu-24.04-arm`), each platform image with its
   provenance (`mode=max`) and SBOM attestations, pushed by digest; then one multi-arch manifest
   per tag (`X.Y.Z` and `X.Y`).
   * Always on `ghcr.io/oliviadb/oliviadb`, with the workflow's `GITHUB_TOKEN`.
   * On Docker Hub, `docker.io/oliviadb/oliviadb`, only when the repository variable
     `OLIVIADB_DOCKERHUB_PUBLISH` is `true`. The login uses the repository secrets
     `DOCKERHUB_USERNAME` and `DOCKERHUB_TOKEN` (a Docker Hub access token with read and write
     scope on the `oliviadb` namespace). Without the variable the Docker Hub steps are skipped.

The arm64 runner (`ubuntu-24.04-arm`) is available to public repositories; the release
workflow is meant to run once the repository is public.

## Steps

1. `./check.sh` green on `main`, and the acceptance gates (the reference replay) passed.
2. Move the `[Unreleased]` section of `CHANGELOG.md` to `[X.Y.Z] - YYYY-MM-DD`; the release
   notes are taken from it.
3. Set the version in the workspace `Cargo.toml` (`[workspace.package] version`), commit
   (`git commit -s`).
4. `git tag -s vX.Y.Z -m "OliviaDB X.Y.Z"` and `git push origin vX.Y.Z`.
5. Watch the workflow. Then check: the Release has every archive, `SHA256SUMS` and the SBOM;
   `docker buildx imagetools inspect ghcr.io/oliviadb/oliviadb:X.Y.Z` lists both platforms (and
   the same on `docker.io/oliviadb/oliviadb` when Docker Hub is on).

## Docker Hub, once

Done by the owner, not by the workflow:

1. Create the `oliviadb` namespace (organization) on Docker Hub and the repository
   `oliviadb/oliviadb` (public).
2. Create an access token for the namespace (read, write).
3. On `OliviaDB/oliviadb`: secrets `DOCKERHUB_USERNAME`, `DOCKERHUB_TOKEN`; variable
   `OLIVIADB_DOCKERHUB_PUBLISH=true`.
