<!-- SPDX-License-Identifier: Apache-2.0 -->
# Stage 7: Cut over

The cut-over moves production: IMS stops updating the databases, their final state is loaded
into OliviaDB and checked, and the jobs are switched. The databases are
**frozen** from the final unload until the switch. You can shorten the freeze by loading an earlier
unload and applying the changes made since ([changes since the unload](data.md)); that needs a
capture program on IMS that writes the change file (or OliviaDB Enterprise, which reads IMS logs),
and the last unit is only known once IMS has stopped. The freeze lasts as long as the last
transfer, apply or load, and the checks take: measure that in the rehearsal and plan the window
from it.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/mainframe-cutover.svg"

<figcaption>Rehearse, freeze IMS and take the final unload, load and check, back up the loaded stores, switch the jobs; if a check fails before the switch, roll back by lifting the freeze on IMS, which was not changed</figcaption>
</figure>

**You are done when** the jobs run against OliviaDB, the first production runs match their
rehearsal, a backup and a point-in-time baseline of the loaded stores exist, and IMS stays
frozen and intact until the point of no return you agreed.

## 1. Before the day

* **Parity holds** for every program that moves (stage 6), on data from a recent unload.
* **A full rehearsal**, timed: freeze a test copy, unload, transfer, convert, load, verify,
  switch the test jobs. The sum is your freeze window; add a margin for a second transfer.
* **The go and no-go checks** written down, with who decides: the checksums, the counts, the
  content comparison and `oliviadb check` of stage 4, and the first runs of step 5 below.
* **The point of no return** agreed: once programs on OliviaDB have committed work that IMS
  does not have, going back means losing that work or applying it on IMS by hand. Before that
  point the rollback is simple (step 6).
* **The empty target**: new, empty stores for the final load. A rehearsal's stores are not
  reused.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, write the cut-over runbook for our move into
    docs/cutover.md from the runbook's Cut over page: the freeze window from the timings of
    our last rehearsal (unload, transfer, convert, load, verify per database, with a margin),
    the go and no-go checks with their commands and owners, the point of no return, and the
    rollback steps. List every job of jcl/ and the switch each needs.
    ```

## 2. Freeze and the final unload

On IMS: stop every program and transaction that updates the databases that move, and keep
them from updating until the switch (your installation's usual way of taking databases out
of update use). Then run the unload programs (or, with OliviaDB Enterprise, the HD
Reorganization Unloads) and record the counts and checksums. Nothing on IMS is deleted or
changed: that is what makes the rollback possible.

## 3. Final load and checks

Load the final unloads into the new, empty stores and verify them exactly as in [stage
4](data.md): checksums, the bulk load per database, counts, the sorted content comparison and
`oliviadb check`. Every check must pass; one that fails is a no-go (step 6).

## 4. Back up and start the point-in-time log

Before the first program writes, take a backup of the loaded stores and a point-in-time
recovery baseline, so that everything after the switch can be recovered to any point (stage
8). The baseline needs the stores' owners stopped for a moment:

<!-- test: guide-mainframe/70-cutover.sh -->
```sh
# IMS is frozen and the final load is in (step 4). Stop the server for the baseline.
sh server-stop
oliviadb backup --store plant --map ORDDB=orders --out cutover-backup > cutover-backup.txt
oliviadb pitr begin --store plant --map ORDDB=orders --out pitr-base > pitr-base.txt
sh server-start
# The switch: the jobs get OLIVIADB_DLI_SERVER and their key; the first run is checked.
OLIVIADB_DLI_SERVER=unix:dli.sock OLIVIADB_DLI_KEY_FILE=batch-key ./run plant lib > first-run.log
cmp reference.log first-run.log && echo "first production run: same call log as the rehearsal"
```

<!-- test: guide-mainframe/70-cutover.out -->
```text
first production run: same call log as the rehearsal
```

* `oliviadb backup --store plant --map ORDDB=orders --out DIR`: a checked copy of both stores,
  consistent at one version (`--map` names every database kept in a store of its own, as
  `dli.databases` does). It works beside a running server too; here the server is stopped
  anyway.
* `oliviadb pitr begin ... --out pitr-base`: the baseline, and from now on the stores keep
  their write-ahead logs, so stage 8 can restore any version after it. It needs the owners
  stopped. Use the same `--store` and `--map` at every later step of the point-in-time
  recovery.
* The first run after the switch is compared with its rehearsal run: the data are the same,
  so its call log must be too.

## 5. Switch

Change the job scripts of stage 5 from the IMS steps to OliviaDB: `OLIVIADB_DLI_SERVER` and
the job's key file (or the store directory for in-process steps). Start with read-only jobs,
check their outputs against the last IMS run on the same data, then the updating jobs. Watch
the server (stage 8, monitoring) through the first cycle of the batch schedule.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, run the cut-over steps 3 to 5 of docs/cutover.md: load
    and verify the final unloads into new stores, back them up with oliviadb backup, start
    the point-in-time baseline with oliviadb pitr begin (server stopped for it), start the
    server and switch the read-only jobs first. Stop at the first failed check and tell me;
    do not switch an updating job before I confirm.
    ```

## 6. Roll back

| When | Roll back by |
|---|---|
| A check of step 3 or 4 fails, before any job switched | lift the freeze on IMS; the jobs never left it. Find the cause on a copy, plan a new date |
| After the switch, before the point of no return | stop the jobs on OliviaDB, lift the freeze on IMS, point the job scripts back. Work done on OliviaDB since the switch is not on IMS: re-run those jobs on IMS, or apply their changes there by hand |
| After the point of no return | no rollback to IMS: recover on OliviaDB (stage 8: restore the backup, or a point in time) |

Keep IMS, its databases and the final unloads unchanged until the point of no return has
passed and the first full batch cycle has been accepted.

Next: [stage 8, operate](operate.md).
