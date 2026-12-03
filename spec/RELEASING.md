<!-- SPDX-License-Identifier: Apache-2.0 -->
# Releasing the specifications

The specifications are versioned with the core: a tag `vX.Y.Z` here marks the documents the
core release X.Y.Z implements (the core pins this repository's commit in `spec.pin`).

1. `./check.sh` green on `main` (it checks the documents against the core at `OLIVIADB_CORE`).
2. Move the `[Unreleased]` section of `CHANGELOG.md` to `[X.Y.Z] - YYYY-MM-DD` and update
   `COMPATIBILITY.md`; commit (`git commit -s`).
3. `git tag -s vX.Y.Z -m "OliviaDB specifications X.Y.Z"` and `git push origin vX.Y.Z`.
4. The core's `spec.pin` names that commit (the core's release checks it).

Nothing is published to a registry; the pages are part of the documentation site
(docs.olivia-db.com, "Specifications").
