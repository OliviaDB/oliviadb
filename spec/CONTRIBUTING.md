# Contributing to the OliviaDB specifications

These documents are the source of truth for OliviaDB's open formats and interfaces; the
core repository keeps a copy pinned to one commit of this one.

* A change to a format or interface comes with the core change that implements it: the core
  generates `oliviadb-api.openapi.json` (`OLIVIADB_WRITE_OPENAPI=1 cargo test -p
  oliviadb-server --test openapi` there) and its `spec/` copy moves to the new commit here.
* Changing a stored format bumps its magic or version field; `COMPATIBILITY.md` says which
  releases work together.
* `./check.sh` must pass: every JSON file parses, the schema-language examples pass the
  core's checker and the JSON Schema. Give it the checker as `OLIVIADB_BIN=<path to
  oliviadb>`, `OLIVIADB_IMAGE=<core image>`, or a core checkout in `OLIVIADB_CORE`;
  `OLIVIADB_COMPARE_OPENAPI=1` also compares the OpenAPI document with the core's.
* Sign off every commit (`git commit -s`); pull request titles follow Conventional Commits.
  Contributions are under Apache-2.0 (`LICENSE`).

Report security issues as [`SECURITY.md`](SECURITY.md) says. Everyone taking part follows
the [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md).
