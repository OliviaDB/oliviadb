# Release support policy

This page says which OliviaDB releases get fixes, for how long, and what stays compatible
between them. It applies to the open core and to OliviaDB Enterprise; the rows that differ
are marked.

## Supported releases

A release line is one minor version, `X.Y` (0.6, 0.7, ...); its patch releases (`X.Y.Z`)
replace each other.

| Release | Supported until | Edition |
|---|---|---|
| Each minor release line | the next minor release, plus 3 months | open core and Enterprise |
| Long-term support (LTS) release, one a year | 2 years after its release | Enterprise |

The policy applies to release lines from 0.6 on; earlier lines were pre-releases and are not supported.

When a line leaves support, upgrade to a supported one: see the upgrade guides
(for example [Upgrading to 0.6.0](upgrade-0.6.md)). The first LTS release will be named on
this page when it ships.

## What a supported release gets

- **Backports** to a supported release are security fixes and fixes for data loss, nothing
  else. Other fixes and all features go into the next release.
- In the open core a backport ships as a patch release of the line. In Enterprise you also
  get hotfix builds and advance notice of security fixes (see
  [OliviaDB Enterprise](enterprise.md#support)).

## Compatibility promises

| Interface | Promise |
|---|---|
| Storage format | A store written by any supported release opens and upgrades in place in a later release; the format mark refuses a release that is too old to read it, and the backup taken before the upgrade is the way back. |
| Network API | Before 1.0, a minor release may change the v1 API, and the upgrade guide of that release lists every change. A patch release changes it only to repair a defect, for example by refusing a request that was accepted by mistake, and the changelog names each such change. There is no promise of serving an N-1 API version before 1.0. |
| C ABI (`liboliviadb_dli`) | Semantic versioning: a program built against an ABI version runs on any later library with the same major version. `spec/COMPATIBILITY.md` lists the versions per release. |

See `spec/COMPATIBILITY.md` and the
[changelog](https://github.com/OliviaDB/oliviadb/blob/main/CHANGELOG.md) for the version
matrix and release-specific upgrade guides.
