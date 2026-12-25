# Security policy

## Reporting a vulnerability

Report it privately at
**<https://github.com/OliviaDB/oliviadb/security/advisories/new>** (GitHub's private
vulnerability reporting; the repository's **Security** tab, "Report a vulnerability", leads
to the same form). Never report it in a public issue, discussion or pull request. Include
what is affected, how to reproduce it, and the impact you see.

## Response time

| Step | Within |
|---|---|
| Acknowledgement of the report | 3 working days |
| First assessment: confirmed or not, severity, affected versions | 10 working days |
| Fix released and advisory published, for a confirmed critical or high severity issue | 30 days, or a date agreed with you |
| Fix released and advisory published, for medium and low severity | the next release |

We agree the disclosure date with you; the fix and the advisory are published together, and
the advisory names the fixed versions. We credit reporters who want to be named.

## Supported versions

| Version | Security fixes |
|---|---|
| The newest release (0.6.x) | yes |
| `main` | yes |
| Any older release | no: upgrade to the newest release |

Until 1.0 only the newest release line gets fixes. From 1.0 on, this table will name every
supported release line and its end date.

## Scope

The engine, the server (network API, MCP), the DL/I library and the container images of
this repository. Problems in third-party dependencies: please report them upstream as
well; `cargo deny check advisories` runs on every pull request and nightly, and Dependabot
proposes dependency updates weekly.

## Known dependency advisories

- [RUSTSEC-2024-0436](https://rustsec.org/advisories/RUSTSEC-2024-0436.html):
  `paste` 1.0.15 in the workspace `Cargo.lock` is unmaintained. There is no
  fixed release and the advisory does not identify a security vulnerability.
  The model dependencies (including Candle and `tokenizers`) use it as a
  compile-time procedural macro. The macro does not execute in shipped binaries
  or process runtime input. Keep the finding visible and revisit it when those
  dependencies no longer require `paste`.
- [RUSTSEC-2026-0543](https://rustsec.org/advisories/RUSTSEC-2026-0543.html):
  `chrono` 0.4.46 is unmaintained. There is no patched release and the advisory
  does not identify a security vulnerability. It comes with `parquet` (the
  Parquet format of the `oliviadb` command and the server). Keep the finding
  visible and revisit it when `parquet` no longer depends on `chrono`.
