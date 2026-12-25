<!-- SPDX-License-Identifier: Apache-2.0 -->
# Troubleshooting a move

What goes wrong after a move, and why. Start with the first thing that differs from IMS (stage
6), not the last; a status code is in the PCB after every call, and an error that prevents a
call is in `oliviadb_last_error()` (in process and through the server alike) or in the
server's log.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/dli-coverage.svg"

<figcaption>Every DL/I call gets one of three answers: what IMS gives, a status IMS gives for a call it cannot do there, or an error that names what is missing; none of them is a silent success</figcaption>
</figure>

## Status codes after a move

| Status | Usual cause after a move | Fix |
|---|---|---|
| GE on a qualified GU or GN that worked on IMS | the key's bytes differ: EBCDIC data with an ASCII program (or the reverse), or a key field converted wrongly | match `runtime` to the programs (stage 2, step 4); check the conversion DBD's key fields (stage 4, step 3) |
| GE, GB earlier than on IMS, or segments missing in a walk | segments missing from the load | the counts and comparison of stage 4, step 5; reload into an empty store |
| Keys in another order, or a range SSA that returns other segments than on IMS, with a normal status | `ascii-be` data: ASCII sorts digits before letters and upper case before lower ([key order](target.md#key-order-what-ascii-be-changes)) | [find the fields](data.md#find-the-fields-whose-order-changes); keep `ebcdic`, or change programs and files together |
| National characters or brackets wrong after the load (`¢`, `\`, `!` where letters belong) | the data is in another EBCDIC code page than 037 | [convert with the right table](data.md#data-in-another-code-page), then reload into an empty store |
| A different order of roots in an unqualified GN on an HDAM database | the randomizing module: `OLVHASH1` under `*`, or a rewritten routine that places keys differently | register the installation's routine (stage 3, step 2) and test it against the IMS routine's blocks and anchor points |
| AC | the SSA names a segment the PCB is not sensitive to: the PSB member differs from IMS's, or a profile (`oliviadb serve --schema`) took the segment away | compare the PSB members; check the profile |
| AM | the call is not allowed by the PCB's or SENSEG's `PROCOPT`, or a profile took that option away | the same |
| AO | a randomizing routine or an exit failed or is not usable, an I/O area too short, FLD without the Fast Path extension, or a call the manuals leave unpredictable under `POS=M` | `oliviadb_last_error()` names the reason |
| AD | GUR (no IMS catalog), GSCD, or a call on the wrong kind of PCB | remove the dependency (stage 1, step 4) |
| AJ | an invalid SSA or command code; subset pointer command codes on a full-function database (no segment has subset pointers) | the SSA's text, byte by byte, in the program's character set |
| II on an ISRT that worked on IMS | the segment exists already: the database was loaded twice, or a test ran on loaded data | reload into an empty store |
| IX | a logical child inserted before its logical parent exists | load the logical parents' database first (stage 4, step 4) |
| XD on SYNC in a batch program | as on IMS: a batch program's SYNC | run the program as a BMP (`oliviadb_set_bmp`) if it was one on IMS |
| BA, or U3303 | a database unavailable to the program | the server's log and `oliviadb check` for that store |
| BC, or U0777 (`-2` from the entry point) | a deadlock: this program was chosen to end (BC after INIT STATUS GROUPB) | as on IMS: the program backs out and retries; check the order in which jobs that run together take records |
| U3310 | a call waited longer than `dli.programs.lock_timeout_s` | find the program that holds the record; raise or remove the timeout |
| `-3` from an entry point (in process) | the call needs a lock another program of the same DL/I system holds; nothing was done | the host retries the call |
| BF on INIT VERSION | no database versioning | remove the dependency |

Every status code, produced or not, with its test or reason: [status code
coverage](../dli-coverage.md#every-status-code).

## Errors before any call

| Message | Cause | Fix |
|---|---|---|
| `store DIR is open in process PID` | a store has one opener at a time: the server, or another program, holds it | stop that process, or run through the server (`OLIVIADB_DLI_SERVER`) |
| `randomizing module X is not registered` | an HDAM DBD names a module with no registration | `dli.randomizers`, `--randomizer`, or the host's `oliviadb_register_randomizer2` (stage 3, step 2); the `oliviadb` command cannot register one |
| `... need the Fast Path extension, which is not registered` (or HALDB) | a DEDB, MSDB, PHDAM, PHIDAM or PSINDEX database on the open core | OliviaDB Enterprise's library |
| `DBD line N: expected ',' or ')' in list` (or similar) on a valid member | a statement runs past column 71 and is cut there | keep members in their columns 1 to 72 as on the mainframe (stage 1, step 1) |
| `PSB line N: unknown statement ROWS` at the server's start | a view PSB in the library directory | keep view PSBs outside `lib/` (stage 2, step 5) |
| `byte offset N is covered by no FIELD of the DBD and is not a space` | `oliviadb bulk convert` cannot convert bytes it has no type for | a conversion DBD whose `FIELD`s cover every byte (stage 4, step 3) |
| `unexpected trailing bytes after 0x00 end marker` | the unload file was padded after its end | write or transfer it without padding (stage 4, step 1) |
| `no unload reader for format hd in this build` | an IMS unload format on the open core's `oliviadb load` | OliviaDB Enterprise's `oliviadb-migrate`, or the portable unload format (`oliviadb load --format ims-unload`) |
| 403 from `oliviadb bulk load` | the operator's view PSB lacks `PROCOPT` I or A, hides or masks a field of the segment, or `ROWS` excludes it; or the key lacks the `admin` and `write` scope | stage 4, step 4 |
| 409 from `oliviadb bulk load` | a segment exists already, its parent is missing, or twins arrive out of order | load into an empty store; keep the unload in hierarchic sequence |
| A PSB refused at scheduling through the server | the key's principal has no grant for it | `dli.programs.grants` (stage 2, step 5) |
| A PSB refused at scheduling with `POS=M` | multiple positioning on HSAM, SHSAM, through a logical database, with `PROCSEQ=`, or on an index database | change the PSB (stage 1, step 4) |

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, our program src/PROGRAM.cbl gets status XX on OliviaDB
    where it got YY on IMS. Reproduce it with the smallest input that shows it, look the
    status up in the runbook's troubleshooting table and on the status code coverage page,
    check the PSB, the runtime and the loaded data as the table says, and tell me the cause.
    If OliviaDB is wrong, write the report: the call, its SSAs, the PCB before and after, and
    the IMS reference.
    ```
