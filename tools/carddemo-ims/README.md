<!-- SPDX-License-Identifier: Apache-2.0 -->
# AWS CardDemo's IMS batch programs on OliviaDB

`run.sh` fetches AWS CardDemo (Apache-2.0) at a pinned commit, defines the database from its DBDs, PSBs and
copybooks, starts one `oliviadb-server` (DL/I, HTTP and SQL), builds `PAUDBLOD`, `PAUDBUNL` and `CBPAUP0C` with
`oliviadb-cobc`, loads through the server, reads an account over HTTP and MCP and with SQL, changes a row with an SQL
`UPDATE`, checks that the unload program wrote it, and runs `CBPAUP0C`, which stops with DL/I status DJ. The walkthrough is `docs/carddemo-ims.md`. It needs `psql` for the SQL steps (no COBOL parse service: OliviaDB reads the copybooks itself); `PORT` and `SQLPORT` choose the server's ports.

```sh
tools/carddemo-ims/run.sh --from-checkout /tmp/carddemo     # builds the OliviaDB commands here
OLIVIADB_HOME=/path/to/binaries tools/carddemo-ims/run.sh /tmp/carddemo
tools/carddemo-ims/demo.sh --from-checkout /tmp/carddemo    # the same, paced for a recording
```

| File | What it is |
|---|---|
| `run.sh` | the whole run; prints `ok` or `FAIL` per check, exit status 1 on a failure. CI job `carddemo-ims` |
| `demo.sh` | `run.sh` with every main command printed first and a pause after it (`PAUSE=seconds`) |
| `codegen.sh`, `codegen/` | after `run.sh`: typed code from the same sources in Java, Python, Rust and TypeScript, each compared field by field with what `PAUDBUNL` wrote (needs the four client libraries checked out; not in CI) |
| `gen_data.py` | the sample data (load files in the layouts of CardDemo's copybooks) and the expected outputs, from a fixed seed |
| `gen_data_test.py` | its tests (run by `check.sh`, no network) |

No CardDemo file is kept here. To move to another CardDemo commit, change `CARDDEMO_SHA` and
the hashes in `run.sh`, run it, and update the page.
