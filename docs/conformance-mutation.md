<!-- SPDX-License-Identifier: Apache-2.0 -->
# DL/I conformance mutation score

A conformance suite can pass 100% of its cases and still fail to catch whole classes of
deviations. OliviaDB measures the fault-detection power of both the DL/I reference-run replay and the
core DL/I test crates by planting deliberate, isolated faults in `oliviadb-dli` and
recording which ones each suite catches.

## How the mutation harness works

* **Compile-time isolation**: every planted fault in `open/crates/oliviadb-dli/src/mutation.rs`
  is gated behind the opt-in Cargo feature `conformance-mutation`. Default builds, release
  builds, `liboliviadb_dli`, and container images do not enable this feature, so the fault
  check compiles to `false` with zero runtime code or environment lookup.
* **Single-build sweep**: when built with `--features oliviadb-dli/conformance-mutation`,
  a fault activates only when `OLIVIADB_DLI_MUTATION=<id>` names it (an unknown name panics
  immediately). With `OLIVIADB_DLI_MUTATION` unset, behaviour is identical to an unmutated
  build, and both runners verify the unmutated baseline before running any fault.
* **Ratchet enforcement**:
  * Core DL/I test crates (`oliviadb-dli`, `oliviadb-dli-ffi`, `oliviadb-dli-jni`,
    `oliviadb-dli-lib`, `oliviadb-dli-serve`, `oliviadb-dli-view`):
    `tools/dli-mutation.sh` against `tools/dli-mutation-ratchet.txt`, run in the nightly CI
    workflow (`.github/workflows/nightly.yml`, job `dli-mutation`).
  * Open DL/I reference-run replay: Enterprise's nightly CI runs a mutation check of its own
    against its ratchet file, when the reference runs are available.
  * Both jobs fail if any previously caught fault becomes missed, if a run hits the timeout
    (a hang is its own verdict and never counts as a catch), and if a declared fault has no
    line in the ratchet file or a line names an undeclared one. The rules are in
    `tools/mutation_ratchet.py`, with negative tests in `tools/mutation_ratchet_test.py`.

## Score by fault class

The tables are the run of 2026-12-14 on version 0.4.0. Which faults each suite catches is held by
the two ratchet files; the line counts are those of the run above.

Measured against the open DL/I reference-run replay (6,643/6,687 lines, 6,645/6,645
baseline ratchet entries) and the six core DL/I test crates (53 test binaries). Expected
outputs come solely from existing reference runs and existing tests.

| Fault class | Planted faults | Reference replay | Core DL/I tests | Combined |
|---|---:|---:|---:|---:|
| `twin-order` (twin-segment order swapped) | 3 | 3/3 (100%) | 2/3 (67%) | 3/3 (100%) |
| `gnp-parentage` (GNP parentage boundary moved one segment) | 3 | 3/3 (100%) | 3/3 (100%) | 3/3 (100%) |
| `status-code` (neighbouring status code returned) | 4 | 4/4 (100%) | 4/4 (100%) | 4/4 (100%) |
| `kfb-update` (PCB key-feedback area not updated) | 3 | 3/3 (100%) | 3/3 (100%) | 3/3 (100%) |
| `unsuccessful-pos` (position after an unsuccessful call changed) | 3 | **0/3 (0%)** | 3/3 (100%) | 3/3 (100%) |
| `hold-and-update` (get-hold and key-immutability rules on REPL/DLET) | 3 | 3/3 (100%) | 2/3 (67%) | 3/3 (100%) |
| **Total** | **19** | **16/19 (84.2%)** | **17/19 (89.5%)** | **19/19 (100%)** |

## Per-fault results

| Class | Fault ID | Planted deviation | Reference replay | Core DL/I tests |
|---|---|---|---|---|
| `twin-order` | `twin-order-first-last` | Swap `FIRST` and `LAST` insert rules for unsequenced and non-unique twins on `ISRT` | Caught (6559/6687, -84 ratchet) | Caught (`oliviadb-dli/calls`) |
| `twin-order` | `twin-order-here-after` | Under `HERE` with a positioned twin, insert after the current twin instead of before it | Caught (6633/6687, -10 ratchet) | Caught (`oliviadb-dli/twin_delete_work`) |
| `twin-order` | `twin-order-here-unpositioned-last` | Under `HERE` with no positioned twin, insert at the end instead of the front | Caught (6607/6687, -36 ratchet) | **Missed** |
| `gnp-parentage` | `gnp-boundary-leak-one` | Allow `GNP` to cross one segment past the established parent before ending `GE` | Caught (6603/6687, -40 ratchet) | Caught (`oliviadb-dli/get_next_rules`) |
| `gnp-parentage` | `gnp-boundary-level-eq` | Allow a qualified `GNP` targeting the parent's own level instead of returning `GP` | Caught (6641/6687, -2 ratchet) | Caught (`oliviadb-dli/get_next_rules`) |
| `gnp-parentage` | `gnp-overwrites-parentage` | Reset established parentage onto the segment returned by `GNP` | Caught (6591/6687, -52 ratchet) | Caught (`oliviadb-dli/get_next_rules`) |
| `status-code` | `status-gb-as-ge` | Return `GE` instead of `GB` when `GN` reaches end of database | Caught (6579/6687, -64 ratchet) | Caught (`oliviadb-dli/get_next_rules`) |
| `status-code` | `status-ge-as-gb` | Return `GB` instead of `GE` when a qualified `GN` finds no match | Caught (6622/6687, -21 ratchet) | Caught (`oliviadb-dli/get_next_rules`) |
| `status-code` | `status-ii-as-ok` | Return blank status instead of `II` on a non-load duplicate unique-key `ISRT` | Caught (6639/6687, -4 ratchet) | Caught (`oliviadb-dli/get_next_rules`) |
| `status-code` | `status-ga-gk-as-ok` | Return blank status instead of `GA` or `GK` on an unqualified `GN`/`GNP` level or type move | Caught (6467/6687, -176 ratchet) | Caught (`oliviadb-dli/get_next_rules`) |
| `kfb-update` | `kfb-skip-get` | Skip updating PCB key feedback length and bytes on successful `GU`/`GN`/`GNP` | Caught (5468/6687, -1176 ratchet) | Caught (`oliviadb-dli/calls`) |
| `kfb-update` | `kfb-skip-isrt` | Skip updating PCB key feedback length and bytes on successful `ISRT` | Caught (4854/6687, -1790 ratchet) | Caught (`oliviadb-dli/multiple_positioning`) |
| `kfb-update` | `kfb-skip-ge` | Skip updating PCB key feedback length and bytes on a `GE` call with a satisfied ancestor | Caught (6613/6687, -30 ratchet) | Caught (`oliviadb-dli/get_next_rules`) |
| `unsuccessful-pos` | `pos-after-gn-ge-unchanged` | Leave PCB position unchanged after a qualified `GN` ends `GE` | **Missed** (6643/6687, 0 lost) | Caught (`oliviadb-dli/get_next_rules`) |
| `unsuccessful-pos` | `pos-after-gnp-ge-to-end` | Advance PCB position to the end of the parent after a qualified `GNP` ends `GE` | **Missed** (6643/6687, 0 lost) | Caught (`oliviadb-dli/get_next_rules`) |
| `unsuccessful-pos` | `pos-after-ii-unchanged` | Leave PCB position unchanged after a non-load `ISRT` fails with `II` | **Missed** (6643/6687, 0 lost) | Caught (`oliviadb-dli/get_next_rules`) |
| `hold-and-update` | `repl-allow-key-change` | Skip `DA` check when `REPL` changes the sequence key field in the I/O area | Caught (6638/6687, -5 ratchet) | Caught (`oliviadb-dli/calls`) |
| `hold-and-update` | `repl-drop-hold` | Clear get-hold state after a successful `REPL` instead of keeping the segment held | Caught (6638/6687, -5 ratchet) | Caught (`oliviadb-dli/shared_calls`) |
| `hold-and-update` | `dlet-allow-key-change` | Skip `DA` check when `DLET` has a modified sequence key field in the I/O area | Caught (6604/6687, -39 ratchet) | **Missed** |

## Open gaps

No expected outputs are invented here. Each entry below specifies the database shape,
program call sequence, and observable output fields needed from an authoritative reference
run (or manual-backed core test) to close the gap.

### Open reference-run gap: `unsuccessful-pos` (0/3 caught by replay)

The existing reference-run suite does not issue a follow-up sequential retrieval immediately
after a failed `GN` (`GE`), a failed qualified `GNP` (`GE`), or a duplicate `ISRT` (`II`),
so none of the three faults in `unsuccessful-pos` changes any replayed output line. Three
reference cases executed on the reference system would close this class:

#### Case 1: Position after an unsuccessful qualified `GN` (`pos-after-gn-ge-unchanged`)

* **Database and PCB shape**: a physical hierarchical database (e.g. HIDAM, unique sequence
  keys) with root `A` over child `B`, `B` over two sibling segment types `C` and `D` (`C`
  defined before `D`), and a second root `A2`. Populate `A1`, `A1/B11`, `A1/B11/C111`,
  `A1/B11/C112`, `A1/B11/D111`, and `A2`. Single-positioning DB PCB (`POS=S`, `PROCOPT=G`,
  `KEYLEN` covering `A+B+C`).
* **Call sequence**:
  1. `GU` with `A(AKEY=A1)` to establish initial position on `A1`.
  2. `GN` with `A(AKEY=A1)`, `B(BKEY=B11)`, `C(CKEY=C113)` (a missing `C` key past `C112`).
  3. Unqualified `GN` (no SSAs) immediately following step 2.
* **Reference output that reveals the fault**: the printed status code, segment name, PCB
  key-feedback area, and I/O area of call 3 (whether call 3 advances from the position after
  the last examined `C` twin rather than remaining at `A1` and returning `B11`).

#### Case 2: Position after an unsuccessful qualified `GNP` (`pos-after-gnp-ge-to-end`)

* **Database and PCB shape**: a physical hierarchical database (e.g. HIDAM, unique sequence
  keys) with root `A` over two sibling dependent types `B` and `E` (`B` defined before `E`),
  populated with `A1`, `A1/B11`, `A1/B12`, `A1/E11`, and `A2`. Single-positioning DB PCB
  (`POS=S`, `PROCOPT=G`).
* **Call sequence**:
  1. `GU` with `A(AKEY=A1)` to establish parentage on `A1`.
  2. `GNP` with `B` (returns first `B`).
  3. `GNP` with `B` (returns second `B`).
  4. `GNP` with `B` (no further `B` under `A1`).
  5. `GNP` with `E` immediately following call 4 (under the same parent `A1`).
  6. A variant with `B` over `C` and `D` (`A1/B11/C111`, `A1/B11/C112`, `A1/B11/D111`,
     `A1/B12`): `GU A=A1 B=B11`, `GNP C=C113`, then unqualified `GN`.
* **Reference output that reveals the fault**: the status code, segment name, PCB
  key-feedback area, and I/O area of call 5 (and of the unqualified `GN` in the variant),
  which distinguish preserving position before `E` / after `C112` from advancing position to
  the end of the established parent `A1` / `B11`.

#### Case 3: Position after a duplicate-key `ISRT` (`pos-after-ii-unchanged`)

* **Database and PCB shape**: a physical hierarchical database (e.g. HIDAM, unique sequence
  keys) with root `A` over child `B`, populated with `A1`, `A1/B11`, `A1/B12`, and `A2`.
  Single-positioning DB PCB (`POS=S`, `PROCOPT=A`).
* **Call sequence**:
  1. `GU` with `A(AKEY=A2)` to position away from `A1/B12`.
  2. `ISRT` with `A(AKEY=A1)` and unqualified `B`, with I/O area containing key `B12`
     (already present under `A1`).
  3. Unqualified `GN` immediately following call 2.
  4. Repeat with a duplicate root `ISRT` (`GU A=A2`, `ISRT A` with key `A1`, then
     unqualified `GN`).
* **Reference output that reveals the fault**: the status code, segment name, PCB
  key-feedback area, and I/O area of call 3 (and the root-duplicate follow-up `GN`), which
  distinguish positioning just before the duplicate segment from leaving position on `A2`.

### Open core-test gaps (caught by reference replay, missed by core tests)

Two faults are caught by the reference-run replay and by no test of the open core
DL/I test crates:

1. **`twin-order-here-unpositioned-last` (`twin-order`)**: a database with an unsequenced
   or non-unique dependent segment defined with `RULES=(,HERE)`, populated with at least two
   twins under a parent `A1`, followed by `GU A(AKEY=A1)` (so the PCB is positioned on the
   parent rather than on any twin), an `ISRT` of a new twin under `A1`, and sequential `GNP`
   calls listing all twins. Observing the returned twin sequence distinguishes inserting at
   the front of the twin chain from inserting at the end.
2. **`dlet-allow-key-change` (`hold-and-update`)**: a database with a uniquely keyed
   segment, a `GHU` call to hold an occurrence, modifying the sequence key bytes in the I/O
   area, and issuing `DLET` with that modified I/O area. Observing the `DLET` status code
   and whether the segment remains retrievable afterwards reveals a missing key-immutability
   check on `DLET`.
