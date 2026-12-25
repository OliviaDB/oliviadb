<!-- SPDX-License-Identifier: Apache-2.0 -->
# AWS CardDemo, natively on OliviaDB

[AWS CardDemo](https://github.com/aws-samples/aws-mainframe-modernization-carddemo) is the open-source
reference application AWS publishes to test modernization tools: COBOL programs, an IMS hierarchical database,
CICS screens, under the Apache-2.0 licence. Its authorization module (the optional extension
`app/app-authorization-ims-db2-mq`) keeps pending credit card authorizations in an IMS HIDAM database. Everything
below runs on Linux.

The story has three moves. **Rehost the COBOL by recompiling it**: GnuCOBOL builds CardDemo's programs, as AWS wrote
them, in one command. **Move the data to OliviaDB at once**: the IMS database definitions load as they are, and the
programs read and write the same segments through the DL/I calls they always made. **Then modernize, program by
program, on the same records**: the moment the data is in OliviaDB it is also a set of SQL tables, a REST
resource, and a source for AI agents over MCP, all on one live copy that the COBOL programs keep using. Nothing is
converted and nothing is copied; a COBOL program can be replaced by a service, a report or an agent one at a time
while the others carry on.

This page does it from an empty directory, on one running server. Every command was run, and the output shown is
what it printed. `tools/carddemo-ims/run.sh` runs the same steps as one script (CI runs it on every change).

## Three commands

For a first look, without the server: CardDemo's four IMS batch programs built with **your** COBOL compiler,
run, their unloads compared with the input, and one account read over MCP. You need the compiler (GnuCOBOL 3.2 or later, or GCC's `gcobol`
on Linux), `git`, `curl` and `python3`; no compiler is installed for you.

```sh
git clone -q https://github.com/aws-samples/aws-mainframe-modernization-carddemo.git carddemo && git -C carddemo checkout -q 59cc6c2fd7ebd7ef7925cad552a01a4b8b6e4d5e
curl -fsSLO https://raw.githubusercontent.com/OliviaDB/oliviadb/v0.7.0/examples/carddemo/start.sh
bash start.sh carddemo          # COBC=gcobol bash start.sh carddemo
```

The script downloads the release for this machine and checks it, prints every command it runs, and stops at
the first failure with the reason. The end of a run with GnuCOBOL 3.2:

```text
ok   PAUDBLOD loaded 22 accounts and 202 authorizations
ok   PAUDBUNL unloaded them: both files are byte for byte what the input says
ok   DBUNLDGS wrote them to GSAM data sets: the details are byte for byte the input's
ok   CBPAUP0C purged the expired authorizations (all of them: the card says 0 days); the database is empty
ok   oliviadb check: clean
     account 1   credit limit 25000.00, balance 10004.75, 9 approved, 1 declined
     ├── 261222  card ****2871  FIRST STATE ATM           200.00
     ...
     └── 5 more authorizations
ok   over MCP the account COBOL wrote: the field names of the copybooks, card numbers masked, read only
```

The last step starts a server on `127.0.0.1` and reads what `PAUDBLOD` wrote the way an AI agent does: the MCP
tool `dli_read`, under a view PSB that may only read and shows the last four digits of the card number. The purge
runs on a copy of the store, so the loaded data stays for it.

It builds `CBPAUP0C` from a copy with one cited correction, which it prints, so
that the purge runs to its end; `--as-published` builds AWS's file instead, which stops with status `DJ`.
It does not run CardDemo's CICS programs and screens, its Db2 and MQ parts or the base application's VSAM batch.

With `gcobol` (Linux) the script first checks a defect of some builds, a wrong `ACCEPT ... FROM DAY` into a
group item (seen in Debian's gcobol 16.2.0), under which the purge would delete nothing and still report
success: such a compiler is refused, gcobol 17 is needed. `gcobol` also needs an OliviaDB later than 0.6.8
([Run a DL/I program](dli-run.md#gcc-cobol-gcobol)).

**Encoding.** The programs here are built with GnuCOBOL, so they are ASCII programs and the
system is `ascii-be`; the data is converted once, at the load. An `ebcdic` system cannot run them.
What HTTP, SQL, MCP and the unloads show of either is in
[What each side sees](mainframe/target.md#what-each-side-sees).

## What runs

CardDemo's own definitions go in unchanged; OliviaDB turns each into what a modern database has.

| CardDemo gives | OliviaDB makes | What you get |
|---|---|---|
| DBD `DBPAUTP0` (HIDAM: root `PAUTSUM0`, children `PAUTDTL1`) | an aggregate: one account with its authorizations | read in one call, no joins; HTTP resource `DBPAUTP0/PAUTSUM0/{account}` |
| DBD `DBPAUTX0`, `PASFLDBD`, `PADFLDBD` (index, GSAM) | the index of the aggregate; GSAM data sets | the same data sets the batch jobs use |
| PSB `PSBPAUTB`, `PAUTBUNL`, `DLIGSAMP`, `PSBPAUTL` | access profiles | what each program, key or SQL user may see and change |
| copybooks `CIPAUSMY`, `CIPAUDTY` | the fields of both segments: names, types, scale | `PA-CREDIT-LIMIT` as `5000.00` over HTTP, `pa_credit_limit numeric(11,2)` in SQL |
| programs `PAUDBLOD`, `PAUDBUNL` (and `DBUNLDGS`) | run as they are, on the server | load, unload, and any DL/I program you add |

## The aggregate

An account and everything that hangs under it is one record, read in one call. In CardDemo's database that is the
authorization summary `PAUTSUM0` with its `PAUTDTL1` authorizations as children, each with its own fields. Account 1
of the sample data, as the steps below read it (card numbers shortened to their last four digits):

```text
account 1                                     PAUTSUM0  credit limit 25000.00, balance 10004.75, 9 approved, 1 declined
├── 261219  T00000058302376  card …2871  FIRST STATE ATM      200.00   approved   fraud: -
├── 261218  T00000165952530  card …4240  SHELL STATION 4417    31.20   approved   fraud: -
├── 261217  T00000844070761  card …2871  BEST BUY 00412      1800.00   declined   fraud: -
├── 261216  T00000929194722  card …4240  CORNER MARKET         12.30   approved   fraud: -
├── 261215  T00000746464885  card …2871  FIRST STATE ATM      200.00   approved   fraud: -
└── ...     5 more PAUTDTL1 children                                              each with its date, response code and merchant
```

This is how the model looks in a bank, as an illustration and not as CardDemo's DBD, which has these two levels: the
same account aggregate also holds the cards, the statements and the disputes as further children, and each card holds
its own authorizations, so one read returns a tree with siblings at every level:

```text
account 1
├── summary                limit 25000.00, balance 10004.75
├── card …2871
│   ├── authorization 261219  FIRST STATE ATM      200.00   approved   fraud: -
│   ├── authorization 261217  BEST BUY 00412      1800.00   declined   fraud: -
│   └── authorization 261215  FIRST STATE ATM      200.00   approved   fraud: -
├── card …4240
│   ├── authorization 261218  SHELL STATION 4417    31.20   approved   fraud: -
│   └── authorization 261216  CORNER MARKET         12.30   approved   fraud: -
├── statement 2026-11
└── dispute  (none open)
```

## 1. What you need

* Linux (x86-64 or arm64, glibc) or macOS.
* [GnuCOBOL](https://gnucobol.sourceforge.io/) 3.2 or later (`apt install gnucobol` on Debian 13 and later; Ubuntu 24.04 ships 3.1.2, too old).
* `git`, `curl`, `python3`, and `psql` (`apt install postgresql-client`) or DBeaver.
* The OliviaDB release archive 0.6.4 or later:

```sh
mkdir carddemo-demo && cd carddemo-demo
T=x86_64-unknown-linux-gnu      # or aarch64-unknown-linux-gnu, aarch64-apple-darwin, x86_64-apple-darwin
curl -fsSLO https://github.com/OliviaDB/oliviadb/releases/download/v0.7.0/oliviadb-v0.7.0-$T.tar.gz
tar -xzf oliviadb-v0.7.0-$T.tar.gz
export OLIVIADB_HOME="$PWD/oliviadb-v0.7.0-$T"
export PATH="$OLIVIADB_HOME:$PATH"
```

## 2. Fetch CardDemo at a pinned commit

CardDemo is licensed under the Apache License 2.0 (its `NOTICE`: "Copyright Amazon.com, Inc. or its affiliates. All
Rights Reserved."). You fetch it from AWS's repository at commit
[`59cc6c2fd7ebd7ef7925cad552a01a4b8b6e4d5e`](https://github.com/aws-samples/aws-mainframe-modernization-carddemo/tree/59cc6c2fd7ebd7ef7925cad552a01a4b8b6e4d5e/app/app-authorization-ims-db2-mq),
so you get exactly the files we ran.

```sh
mkdir carddemo && cd carddemo
git init -q
git fetch -q --depth 1 https://github.com/aws-samples/aws-mainframe-modernization-carddemo.git 59cc6c2fd7ebd7ef7925cad552a01a4b8b6e4d5e
git checkout -q FETCH_HEAD
git rev-parse HEAD
cd ..
CD=carddemo/app/app-authorization-ims-db2-mq
ls $CD/ims
```

```text
59cc6c2fd7ebd7ef7925cad552a01a4b8b6e4d5e
DBPAUTP0.dbd
DBPAUTX0.dbd
DLIGSAMP.PSB
PADFLDBD.DBD
PASFLDBD.DBD
PAUTBUNL.PSB
PSBPAUTB.psb
PSBPAUTL.psb
```

## 3. Define the database from the DBDs, PSBs and copybooks

The four DBDs and four PSBs are read as AWS wrote them: the four PSBs become access profiles.

```sh
mkdir -p lib out mod
cp $CD/ims/* lib/
oliviadb schema export --lib lib --name carddemo > out/schema.olv
grep -c '^profile ' out/schema.olv
```

```text
4
```

A DBD names a segment's key and little else; the meaning of the bytes is in the copybooks. One small file says
which copybook is which segment's record, and `oliviadb codegen` reads both copybooks and writes the mapping the
server uses (OliviaDB reads the copybooks itself, no parse service is needed; it also writes typed Java records and repositories for a client of the Java SDK, see
[Java from DBD, PSB and copybooks](dli-codegen.md)):

```sh
cat > out/copybooks.json <<'EOF'
{"segments": {"PAUTSUM0": {"copybook": "CIPAUSMY"}, "PAUTDTL1": {"copybook": "CIPAUDTY"}}}
EOF
oliviadb codegen java --dbd lib --psb lib --copybooks $CD/cpy --copybook-map out/copybooks.json \
  --package demo.carddemo --out out/java --emit-json out/mapping.json
```

```text
4 databases, 3 segments, 4 PSBs: 9 Java files, mapping in out/mapping.json
```

The sample data comes from a small script, in the record layouts of the two copybooks: 22 accounts, each with its
credit and cash limits, balances, and a run of authorizations at everyday merchants (some declined, with the
reason codes CardDemo's authorization screen decodes), 202 in all. Dates are relative to the day you run it, and the same day gives
the same bytes. Account 1 is the one the examples below use:

```sh
curl -fsSLO https://raw.githubusercontent.com/OliviaDB/oliviadb/v0.7.0/tools/carddemo-ims/gen_data.py
python3 -I gen_data.py gen out $(date +%y%j)
```

```text
PAUTSUM0 22
PAUTDTL1 202
```

## 4. Start the server: DL/I, HTTP and SQL

One server, one store, three ways in. The programs reach it by a Unix socket (`dli.programs`), `curl` and agents by
HTTP under a read-only key and a view PSB, and SQL clients by the PostgreSQL protocol under a user whose PSB may
also change data. `dli.mapping` is the file of the previous step.

```sh
(umask 077; echo "demo-key-$(date +%s)" > out/api-key; echo carddemo > out/sql-password)
cat > out/view.psb <<'EOF'
         PCB   TYPE=DB,DBDNAME=DBPAUTP0,PROCOPT=G,KEYLEN=14
         SENSEG NAME=PAUTSUM0,PARENT=0
         SENSEG NAME=PAUTDTL1,PARENT=PAUTSUM0
         PSBGEN LANG=COBOL,PSBNAME=PAUVIEW
         ROWS  DBDNAME=DBPAUTP0,ALL=YES
         END
EOF
cat > out/sqluser.psb <<'EOF'
         PCB   TYPE=DB,DBDNAME=DBPAUTP0,PROCOPT=A,KEYLEN=14
         SENSEG NAME=PAUTSUM0,PARENT=0
         SENSEG NAME=PAUTDTL1,PARENT=PAUTSUM0
         ROWS  DBDNAME=DBPAUTP0,ALL=YES
         PSBGEN LANG=COBOL,PSBNAME=SQLUSER
         END
EOF
mkdir -p data store sock
cat > out/config.json <<EOF
{"listen": "127.0.0.1:8080", "dir": "$PWD/data",
 "api_keys": [{"sha256": "$(oliviadb-server --hash-key - < out/api-key)",
               "tenant": "demo", "principal": "app", "scopes": ["read", "write"]}],
 "dli": {"store": "$PWD/store", "library": "$PWD/lib", "runtime": "ascii-be",
         "mapping": "$PWD/out/mapping.json",
         "views": {"demo": {"app": "$PWD/out/view.psb"}},
         "programs": {"unix": "$PWD/sock/dli.sock", "grants": {"demo": {"app": ["PSBPAUTB", "PAUTBUNL"]}}}},
 "sql": {"listen": "127.0.0.1:5433", "writes": true,
         "users": [{"name": "carddemo", "psb": "$PWD/out/sqluser.psb",
                    "password": "$(oliviadb-sql-server --scram < out/sql-password)"}]}}
EOF
oliviadb-server --config out/config.json > out/server.log 2>&1 &
echo $! > out/server.pid
until curl -fs http://127.0.0.1:8080/readyz; do sleep 0.3; done
echo
cat out/server.log
```

```text
{"status":"ok"}
oliviadb-server DL/I databases, read only, held exclusively: DBPAUTP0
oliviadb-server DL/I programs through the native protocol; grants app: PSBPAUTB PAUTBUNL
oliviadb-server SQL projection of the DL/I databases on 127.0.0.1:5433 (PostgreSQL protocol, writes on the DL/I databases as DL/I calls)
oliviadb-server DL/I programs on /…/sock/dli.sock
oliviadb-server listening on 127.0.0.1:8080 (plain HTTP, loopback only)
oliviadb-server http_limits rates: per address 20000/s, burst 40000, per caller 10000/s, burst 20000 (0 switches a limit off)
```

## 5. Build CardDemo's programs: one command

`oliviadb-cobc` is GnuCOBOL's `cobc` with the translation of `EXEC DLI` built in; for these programs, which call
`CBLTDLI` directly, it is `cobc`. The options are `cobc`'s.

```sh
for p in PAUDBLOD PAUDBUNL; do
  oliviadb-cobc --dbd lib -m -o mod/$p.so -I $CD/cpy $CD/cbl/$p.CBL
done
ls mod
```

```text
PAUDBLOD.so
PAUDBUNL.so
```

(`cobc` warns that `IMSFUNCS.CPY` has no newline at its end; that is all.)

Each program can also be built as an executable that is its own region, started without
`oliviadb-dlirun` ([`oliviadb-cobc -x`](dli-run.md#an-executable-oliviadb-cobc-x)). The steps below
show the runner; the executable of a step takes the same `DD_` variables and variables of the run:

```sh
oliviadb-cobc -x --dbd lib --psb PSBPAUTB --bmp -I $CD/cpy -o PAUDBLOD $CD/cbl/PAUDBLOD.CBL
oliviadb-cobc -x --dbd lib --psb PAUTBUNL -I $CD/cpy -o PAUDBUNL $CD/cbl/PAUDBUNL.CBL
```

`DD_INFILE1=out/ROOT.FILEO DD_INFILE2=out/CHILD.FILEO ./PAUDBLOD` is then the load of step 6, and
`DD_OUTFIL1=out/OUTFIL1 DD_OUTFIL2=out/OUTFIL2 ./PAUDBUNL` the unload of step 8.

## 6. Load the database through the server

`oliviadb-dlirun` plays the part of the region controller of `LOADPADB.JCL`: `PAUDBLOD`, a BMP on `PSBPAUTB`. With
`OLIVIADB_DLI_SERVER` set, every DL/I call of the program goes to the server, which holds the store. A file the
program assigns to `INFILE1` is the variable `DD_INFILE1`, as GnuCOBOL maps it.

```sh
export OLIVIADB_DLI_SERVER=unix:$PWD/sock/dli.sock OLIVIADB_DLI_KEY_FILE=$PWD/out/api-key
DD_INFILE1=out/ROOT.FILEO DD_INFILE2=out/CHILD.FILEO \
  oliviadb-dlirun --lib lib --module mod BMP,PAUDBLOD,PSBPAUTB > out/PAUDBLOD.out
grep -c '^ROOT INSERT SUCCESS' out/PAUDBLOD.out
grep -c '^CHILD SEGMENT INSERTED SUCCESS' out/PAUDBLOD.out
```

```text
22
202
```

## 7. Read an account over HTTP

Ask by path: database, segment type, key. The answer names every field of the copybook, with its type and scale:

```sh
KEY=$(cat out/api-key); URL=http://127.0.0.1:8080
curl -fsS -H "Authorization: Bearer $KEY" "$URL/v1/dli/DBPAUTP0/PAUTSUM0/1" | python3 -m json.tool
```

```json
{
    "fields": {
        "ACCNTID": "1",
        "PA-ACCOUNT-STATUS(1)": "AC",
        "PA-ACCOUNT-STATUS(2)": "",
        "PA-ACCOUNT-STATUS(3)": "",
        "PA-ACCOUNT-STATUS(4)": "",
        "PA-ACCOUNT-STATUS(5)": "",
        "PA-ACCT-ID": "1",
        "PA-APPROVED-AUTH-AMT": "2162.28",
        "PA-APPROVED-AUTH-CNT": 9,
        "PA-AUTH-STATUS": "A",
        "PA-CASH-BALANCE": "0.00",
        "PA-CASH-LIMIT": "5000.00",
        "PA-CREDIT-BALANCE": "10004.75",
        "PA-CREDIT-LIMIT": "25000.00",
        "PA-CUST-ID": "1",
        "PA-DECLINED-AUTH-AMT": "1800.00",
        "PA-DECLINED-AUTH-CNT": 1
    },
    "key": {
        "ACCNTID": "1"
    },
    "layout": "sha256:3ab2d75c61a7faed290152666e61a8b7c58ece642ac7551373416f02556f21d2",
    "path": "DBPAUTP0/PAUTSUM0/1",
    "type": "PAUTSUM0",
    "version": "117818022799278080"
}
```

The account's authorizations are its children; the same call with `PAUTDTL1` and a `limit`:

```sh
curl -fsS -H "Authorization: Bearer $KEY" "$URL/v1/dli/DBPAUTP0/PAUTSUM0/1/PAUTDTL1?limit=2" | python3 -c '
import json, sys
for n in json.load(sys.stdin)["nodes"]:
    f = n["fields"]
    print(f["PA-AUTH-ORIG-DATE"], f["PA-CARD-NUM"], f["PA-MERCHANT-NAME"], f["PA-TRANSACTION-AMT"])'
```

```text
261219 4000034005652871 FIRST STATE ATM 200.00
261218 4000307122554240 SHELL STATION 4417 31.20
```

The first column is the date of the authorization as `YYMMDD`: the data is generated relative to the day you run it.
The route is read only (a `POST` is answered 405) and a request without the key 401.

## 8. SQL on the same data, and a change made by SQL

The databases are SQL tables too, one per segment type, with the copybook's names as columns (`-` as `_`), the
key of the parent in the child, and packed amounts as `numeric` with their scale. Connect with any PostgreSQL client:
`psql`, DBeaver (driver PostgreSQL, host `127.0.0.1`, port `5433`, database `oliviadb`, user `carddemo`, no SSL), a
BI tool.

```sh
export PGPASSWORD=$(cat out/sql-password)
SQL="host=127.0.0.1 port=5433 user=carddemo dbname=oliviadb"
psql -X "$SQL" -c '\d dbpautp0.pautsum0'
```

```text
                       Table "dbpautp0.pautsum0"
        Column        |     Type      | Collation | Nullable | Default 
----------------------+---------------+-----------+----------+---------
 pa_acct_id           | numeric(11,0) |           | not null | 
 accntid              | numeric(11,0) |           |          | 
 pa_cust_id           | numeric(9,0)  |           |          | 
 pa_auth_status       | character(1)  |           |          | 
 pa_account_status_1_ | character(2)  |           |          | 
 pa_account_status_2_ | character(2)  |           |          | 
 pa_account_status_3_ | character(2)  |           |          | 
 pa_account_status_4_ | character(2)  |           |          | 
 pa_account_status_5_ | character(2)  |           |          | 
 pa_credit_limit      | numeric(11,2) |           |          | 
 pa_cash_limit        | numeric(11,2) |           |          | 
 pa_credit_balance    | numeric(11,2) |           |          | 
 pa_cash_balance      | numeric(11,2) |           |          | 
 pa_approved_auth_cnt | numeric(5,0)  |           |          | 
 pa_declined_auth_cnt | numeric(5,0)  |           |          | 
 pa_approved_auth_amt | numeric(11,2) |           |          | 
 pa_declined_auth_amt | numeric(11,2) |           |          | 
Indexes:
    "pautsum0_pkey" PRIMARY KEY, btree (pa_acct_id)
Referenced by:
    TABLE "dbpautp0.pautdtl1" CONSTRAINT "pautdtl1_parent_fkey" FOREIGN KEY (pautsum0_pa_acct_id) REFERENCES dbpautp0.pautsum0(pa_acct_id)

```

Query the authorizations of the account, then change one with `UPDATE`. The `UPDATE` is a DL/I replace under the
SQL user's PSB (`PROCOPT=A`), so the COBOL programs and every other reader see it the moment it commits.

```sh
psql -X "$SQL" -c "select pa_transaction_id, pa_card_num, pa_merchant_name, pa_transaction_amt from dbpautp0.pautdtl1 where pautsum0_pa_acct_id = 1 order by paut9cts limit 2"
psql -X "$SQL" -c "update dbpautp0.pautdtl1 set pa_merchant_name = 'CHANGED BY SQL' where pautsum0_pa_acct_id = 1 and pa_transaction_id = 'T00000058302376'"
psql -X "$SQL" -c "select pa_transaction_id, pa_merchant_name from dbpautp0.pautdtl1 where pautsum0_pa_acct_id = 1 and pa_transaction_id = 'T00000058302376'"
```

```text
 pa_transaction_id |   pa_card_num    |    pa_merchant_name    | pa_transaction_amt 
-------------------+------------------+------------------------+--------------------
 T00000058302376   | 4000034005652871 | FIRST STATE ATM        |             200.00
 T00000165952530   | 4000307122554240 | SHELL STATION 4417     |              31.20
(2 rows)

UPDATE 1
 pa_transaction_id |    pa_merchant_name    
-------------------+------------------------
 T00000058302376   | CHANGED BY SQL        
(1 row)

```

## 9. CardDemo's unload program sees the change

`PAUDBUNL` (`UNLDPADB.JCL`, a DL/I batch region on `PAUTBUNL`) walks the database with `GN` and `GNP` and writes it
to flat files. It does not know that SQL exists:

```sh
DD_OUTFIL1=out/OUTFIL1 DD_OUTFIL2=out/OUTFIL2 oliviadb-dlirun --lib lib --module mod DLI,PAUDBUNL,PAUTBUNL > out/PAUDBUNL.out
echo "exit $?"
grep -a -o 'CHANGED BY SQL *' out/OUTFIL2
curl -fsS -H "Authorization: Bearer $KEY" "$URL/v1/dli/DBPAUTP0/PAUTSUM0/1/PAUTDTL1?limit=1" \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)["nodes"][0]["fields"]["PA-MERCHANT-NAME"])'
```

```text
exit 0
CHANGED BY SQL        
CHANGED BY SQL
```

The merchant name the SQL client wrote is in the record the COBOL program wrote, and over HTTP.

## 10. An agent on the same data

The server speaks MCP at `/mcp`. The same key, under the same read-only view PSB, gives an agent the tool
`dli_read`, and it sees the same named fields:

```sh
META='"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}'
curl -fsS -X POST -H "Authorization: Bearer $KEY" -H 'Content-Type: application/json' \
  -H 'MCP-Protocol-Version: 2026-07-28' -H 'Mcp-Method: tools/call' -H 'Mcp-Name: dli_read' "$URL/mcp" \
  -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{$META,\"name\":\"dli_read\",\"arguments\":{\"path\":\"DBPAUTP0/PAUTSUM0/1\"}}}" \
  | python3 -c 'import json,sys; f=json.load(sys.stdin)["result"]["structuredContent"]["fields"]; print(f["PA-ACCT-ID"], f["PA-CREDIT-LIMIT"], f["PA-APPROVED-AUTH-CNT"])'
```

```text
1 25000.00 9
```

A card number is not something an agent needs in full. Add a `MASK` statement to the view PSB of step 4 (the field
is `PA-CARD-NUM` of the copybook: the mapping makes it a field of the view, and the DBD does not need to declare it).
A statement is cut at column 71 of a card: end the first line with a comma, put `X` in column 72 and continue in column
16. Restart the server with the new view and read the authorizations of the account again, as an agent:

```sh
python3 - <<'EOF'
mask = "         MASK  DBDNAME=DBPAUTP0,SEGMENT=PAUTDTL1,FIELD=PA-CARD-NUM,".ljust(71) + "X\n" + " " * 15 + "HOW=(PARTIAL,4)\n"
s = open("out/view.psb").read()
i = s.index("         ROWS")
open("out/view.psb", "w").write(s[:i] + mask + s[i:])
EOF
kill $(cat out/server.pid); wait
oliviadb-server --config out/config.json > out/server.log 2>&1 &
echo $! > out/server.pid
until curl -fs http://127.0.0.1:8080/readyz > /dev/null; do sleep 0.3; done
curl -fsS -X POST -H "Authorization: Bearer $KEY" -H 'Content-Type: application/json' \
  -H 'MCP-Protocol-Version: 2026-07-28' -H 'Mcp-Method: tools/call' -H 'Mcp-Name: dli_read' "$URL/mcp" \
  -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{$META,\"name\":\"dli_read\",\"arguments\":{\"path\":\"DBPAUTP0/PAUTSUM0/1/PAUTDTL1\",\"limit\":2}}}" \
  | python3 -c 'import json,sys
for n in json.load(sys.stdin)["result"]["structuredContent"]["nodes"]: print(n["fields"]["PA-CARD-NUM"])'
```

```text
************2871
************4240
```

The agent, `curl` over HTTP (step 7) and SQL users under a PSB with the same `MASK` get the masked text; CardDemo's own
programs run under their PSBs and still read the full number. `SENFLD NAME=<copybook field>,START=n` in a view PSB
grants only the named copybook fields in the same way. View PSBs, `dli_read` and `MASK` are part of the open server;
search, watches and reads as of a past time over a replica of IMS data are Enterprise
([agent data](agent-data.md#open-core-and-enterprise)).

For an agent client, point it at `https://<server>/mcp` with the key (see [MCP](mcp.md)): it lists `dli_read` next to
the memory and agent-state tools, and what it may read is what the key's view PSB says.

Stop the server and check the store:

```sh
kill $(cat out/server.pid); wait
oliviadb check --store store --lib lib --ascii > check.txt
tail -1 check.txt
```

```text
result: clean (0 errors, 0 warnings)
```

## Typed code in Java, Python, Rust and TypeScript

The same DBDs, PSBs and copybooks give [typed code](dli-codegen.md) in four languages.
`tools/carddemo-ims/codegen.sh` (in the repository, with the four libraries checked out; its
header names them) runs after `run.sh` on the same work directory: CardDemo's unload program
`PAUDBUNL` writes the database to files, a small COBOL program prints every field of them
through CardDemo's own copybooks, and the generated code of each language reads the database.
All four give the 21 summaries and 202 authorizations with every field equal to what the COBOL
programs wrote:

```text
ok   python: 21 summaries and 202 details, every field as PAUDBUNL wrote it
ok   rust: 21 summaries and 202 details, every field as PAUDBUNL wrote it
ok   typescript: 21 summaries and 202 details, every field as PAUDBUNL wrote it
ok   java: 21 summaries and 202 details, every field as PAUDBUNL wrote it
```

The sample data has one summary whose account id is not a number (`PAUDBUNL` skips it). The
generated code does not skip it silently: reading all roots refuses it and names `PA-ACCT-ID`.

## Ask your agent

!!! agent "Ask your agent"
    ```text
    Repeat the page https://docs.olivia-db.com/latest/carddemo-ims/ from scratch in a new empty
    directory, step by step, running every command in the order the page gives. Install the
    OliviaDB release archive for this machine (0.6.4 or later) and GnuCOBOL 3.2 or later; fetch
    AWS CardDemo at commit 59cc6c2fd7ebd7ef7925cad552a01a4b8b6e4d5e; define the database from its
    DBDs, PSBs and copybooks; start oliviadb-server with the DL/I, HTTP and SQL listeners; build
    PAUDBLOD and PAUDBUNL with oliviadb-cobc; load the database through the server; read account
    1 with curl; change one authorization with an SQL UPDATE in psql; run PAUDBUNL and
    show that it wrote the change; read the account over MCP with dli_read, then add a MASK of
    PA-CARD-NUM to the view PSB, restart the server and read the authorizations again. Do not change anything
    the page does not say. After each step, tell me what you saw: the counts, the return codes, the
    first lines of every answer. If a step fails, stop, show me the error and what you tried. At the
    end say which steps passed.
    ```

## Repeat with your own IMS application

The same five moves work for any IMS application whose DBD, PSB and copybook sources you have:

1. **Put the sources in a directory**: the DBDGEN and PSBGEN sources in `lib/`, the copybooks of the segments'
   record areas in `cpy/`. `oliviadb schema export --lib lib` reads them and prints the schema; every PSB is a profile.
2. **Say which copybook is which segment** in `copybooks.json` (a segment with a copybook named like it needs no entry;
   REDEFINES variants are told apart by a rule, see [Java from DBD, PSB and copybooks](dli-codegen.md#copybooks)),
   and run `oliviadb codegen java --emit-json mapping.json`.
3. **Load your data**: with your own load program through the server, as in step 6.
4. **Build and run your programs**: `oliviadb-cobc [cobc options] PROG.cbl` for each COBOL program, with or without
   `EXEC DLI` commands, then `oliviadb-dlirun REGION,PROGRAM,PSB` with the region and PSB of your JCL
   (see [Run a DL/I program](dli-run.md)).
5. **Open the data to the rest of your estate**: the SQL listener for reports and tools, HTTP for services, MCP for
   agents, each under its own PSB, and replace a program when you want to, because all of them work on the same records.

For help with the first run, [ask your agent](#ask-your-agent) to repeat this page on your sources.
