# DL/I delete and reload (issue #12)

[Issue #12’s `repro.c`](https://github.com/OliviaDB/oliviadb/issues/12), unchanged:
HIDAM with a keyed PART root, six keyed STOCK children and three unkeyed DESC
children (`RULES=(,FIRST)`) per root. Each run uses a fresh store, sync enabled,
`PROCOPT=A` and one sync point per phase. Delete is repeated unqualified root
`GHU` (root segment name, no qualification) / `DLET` until `GE`. Reload repeats
the original inserts. Timings are wall-clock seconds, including the sync point.

Apple M3 Max, macOS arm64, release Rust build with debug info for sampling;
C driver built with `cc -O2`. One run per size and build; baseline `9896a9e`.

| PART roots | Segments | Fresh load before → after | Delete before → after | Reload before → after |
|---:|---:|---:|---:|---:|
| 500 | 5,000 | 0.03 → 0.03 | 0.06 → 0.01 | 0.30 → 0.02 |
| 1,000 | 10,000 | 0.04 → 0.03 | 0.22 → 0.01 | 1.12 → 0.03 |
| 2,000 | 20,000 | 0.07 → 0.06 | 0.83 → 0.03 | 4.44 → 0.07 |
| 4,000 | 40,000 | 0.13 → 0.13 | 3.31 → 0.05 | 17.53 → 0.13 |

Before the fix, the twin scan’s unbounded seek skipped committed tombstones
beyond the requested group to reach the next live key. The delete loop’s GHU
restarted at the beginning and merged all preceding pending deletes on every
call. The fix bounds twin and delete-subtree iterators, and lets a plain root
GU/GHU reuse the previous first root as a seek lower bound while the committed
tree is unchanged and no buffered operation could make an earlier key visible.
