# Storage layout: clustered records and data set groups

A DL/I database record is a root and its dependents. OliviaDB keeps every database in one ordered key space, and the **default
layout is clustered**: a root, its children, their children and so on are one contiguous range of keys, in hierarchic
sequence. A **data set group** takes some segment types out of that range and stores them apart, in a group of their own.
Nothing a program sees changes: the same calls give the same segments, positions, parentage, twin order, locks and
status codes with groups and without. Only the blocks the engine reads and writes differ. The other kinds of index are on the
[Indexes](indexes.md) page.

## Why there are two layouts

| | Clustered (default) | Data set groups |
|---|---|---|
| One whole record (a GU of the root, then GNP) | one contiguous range: the fewest blocks | the root's range plus one range in each group: one more block read per group the record has dependents in |
| A walk over one segment type across many records (every account, in a batch update) | reads every block of the range, because the type's segments lie among their siblings and dependents: a range several times the cache is read from disk on every pass | reads the group's blocks only |
| Inserting a dependent | into the record's range | into the group's range |
| Everything else (locks, commit, recovery, replication) | as is | as is: a unit of work that writes several groups is one atomic commit |

**Use clustered** when programs read whole records (a customer with its accounts and their transactions), or when the
database fits the cache, or when you do not know. **Use groups** when a program walks one segment type across the whole
database (a nightly update of every account, a scan of every card), the segments of that type are small next to the rest
of the record, and the database is larger than the cache. Group only the types such walks use: every group a record has
dependents in costs one more block read when the record is read whole.

A walk reads one group only when the call is a search for that segment type over the whole database (an unqualified or
key-qualified `GN`/`GHN` with an SSA naming the type, and no qualification or command code on the segments above it).
Any other call reads what it needs from every group it touches, and returns the same answer.

## Declare the groups

### In a DBD

A `DATASET` statement before the `SEGM` statements puts them in a group. The first `DATASET` statement is the primary group
(clustered with the root); each later one defines a secondary group. An HDAM or HIDAM database has at most 10 groups
(IBM IMS System Utilities, SC19-3662, "DATASET statements" and "Rules for dividing a database into multiple data set groups"). A label
shared by `DATASET` statements puts the segments that follow in the group of the first statement with that label, as in the
manual's table:

<!-- test: schema-storage-layout/02-groups.dbd -->
```text
         DBD   NAME=BANKDB,ACCESS=(HIDAM,VSAM)
         DATASET DD1=PRIMARY
         SEGM  NAME=CUSTOMER,PARENT=0,BYTES=200
         FIELD NAME=(CUSTNO,SEQ,U),BYTES=10,START=1
         DATASET DD1=ACCTS
         SEGM  NAME=ACCOUNT,PARENT=CUSTOMER,BYTES=120
         FIELD NAME=(ACCTNO,SEQ,U),BYTES=12,START=1
         DATASET DD1=TXNS
         SEGM  NAME=TXN,PARENT=ACCOUNT,BYTES=80
         FIELD NAME=(TXNNO,SEQ,U),BYTES=6,START=1
```

The DBD is read by the bulk converter, which refuses a group layout it does not accept (this page's example is run by the documentation tests):

<!-- test: schema-storage-layout/03-convert.sh -->
```sh
: > empty.ndjson
oliviadb bulk convert --dbd 02-groups.dbd --from ndjson --to ims-unload --in empty.ndjson --out empty.unl >/dev/null
test -s empty.unl
echo converted
```

<!-- test: schema-storage-layout/03-convert.out -->
```text
converted
```

OliviaDB uses the statement for the grouping only. The operands that place a data set on a device (`DD1=` names the group in
messages, `BLOCK=`, `SIZE=`, `DEVICE=`, `FRSPC=`, `SCAN=`) have no effect: a group is a key range of the store, not a file.
The manual does not say what a labelled `DATASET` without operands means when no earlier statement carries the label: it is
refused, as is a second `DATASET` in a database that is not HDAM or HIDAM, more than 10 groups, and `SEGM ... DSGROUP=` (HALDB).
The pointer rule of the manual (parent and children in different groups must be connected by physical child and twin
pointers) concerns IBM's pointer choice; OliviaDB has no pointers to choose.

### In a schema (`.olv`)

`group NAME` on a record type stores that type and its descendants in the group; a descendant can name another group or
`primary` (clustered, the default). The root is always primary.

<!-- test: schema-storage-layout/01-groups.olv -->
```text
schema bank version 1

aggregate Customer {
  key id: string(12)
  1 name: string(80)

  child Account [number: string(20)] unique {
    group accounts
    1 currency: string(3)

    child Txn [posted: timestamp desc, seq: int32] unique {
      group txns
      1 amount: decimal(18,2)
    }

    child Statement [period: string(7)] unique {
      group primary
      1 closing: decimal(18,2)
    }
  }
}
```

Here `Account` is in group `accounts`, `Txn` in `txns`, `Statement` back in the clustered layout. An imported DBD with
`DATASET` statements gives the same groups, and `oliviadb schema export` (text and `--json`) writes the `group` of each type that differs from its parent's. At most 9 groups besides `primary`.

## A database keeps its layout

The layout is recorded in the catalog when the database is created. Opening a database that holds data with a definition
whose groups differ is refused with an error that says to regroup; nothing is read or written with the wrong layout. A
database without data takes the new layout. `oliviadb schema plan` says the same before you deploy: a type that moves to another group (its own, or the one it inherits from its parent) is a breaking layout change, not "no changes".

## Change the layout of an existing database

Regrouping is an **offline unload and reload**: no online regroup exists, because every segment of a moved type changes
its stored key.

1. Stop the programs that use the database.
2. Unload it with the old definition (`oliviadb extract --store DIR --lib DIR --dbd NAME --out FILE`, [text extract and load](operations.md#text-extract-and-load-oliviadb-extract-oliviadb-load)).
3. Define the database with the new groups (change the DBD or the `group` lines) in a new, empty directory or store.
4. Reload with `oliviadb load` (`--in FILE`), or the bulk load.
5. Check it (`oliviadb check`) and compare the segment counts.

The reload writes each group in key order; allow for the time of a load. The default layout is unchanged for every
database that declares no groups, and such a database needs nothing done on upgrade.

## Whole-record reads: check the locality, order the types

A program that reads a whole record (a GU of the root, then GNP over its children) is fastest when the record is in one or
two data blocks. The position of a segment in the record follows **hierarchic order**, the order of the `SEGM` statements
(of the `record` types of a schema): under one parent, every occurrence of the first child type comes before the first
occurrence of the second, whatever the sequence fields say. Twins of a type are unbounded, so a type declared behind one
with many large twins starts far into the record, in a later block.

`oliviadb check` reports it for every physical database, from the stored data, beside the integrity findings (read only; the
same section is in the JSON report, and in `GET /v1/admin/check` of a server with a `dli` section: its `databases` list
the DL/I databases with their locality, and the report holds the server's trees and the DL/I stores together). From a test database of two records (one with 1 HIST, one
with 100) and a 512-byte block:

```text
database ACCTDB: 105 segments, 0 index entries, 0 logical-link entries
  record locality: 2 records, mean 3277 bytes, largest 6396 bytes, block size 512; 1 (50.0%) need more than one block
    records by blocks needed: 1 block: 1, 5-16 blocks: 1
    ACCT       level 1          2 segments           66 bytes, first occurrence 0 bytes into a record
    HIST       level 2        101 segments         6363 bytes, first occurrence 33 bytes into a record
    NOTE       level 2          2 segments          126 bytes, first occurrence 3214 bytes into a record
INFO locality-order store 0 ACCTDB: segment NOTE begins on average 3214 bytes into a record (block size 512) because HIST and its dependents, declared before it under ACCT, take 3181 bytes per record; declare NOTE before HIST if programs read it often
```

- **The reorder the advice asks for** is an unload and a load under the changed declaration: `oliviadb unload` the
  database, declare the type before the one that pushes it back, and `oliviadb load --unsorted` the extract (the default
  sorted load refuses an extract that is not in key order under the new hierarchic order). The check then reports the
  type near the start of the record and the finding is gone.
- **Record bytes against the block size.** The bytes of a record are its stored entries (key and value of each segment, before
  block compression), counted from the root to its last dependent. "Blocks needed" is the least number of data blocks that
  many bytes occupy (`ceil(bytes / block size)`); a record also touches one more block when it does not start at a block
  boundary. The classes are 1, 2, 3 to 4, 5 to 16 and more than 16 blocks. The share needing more than one block is the share
  of whole-record reads that cannot be served from one block.
- **Types a record spans.** Per segment type: its level, its segments, its bytes, and how many bytes into a record its first
  occurrence lies on average. A type with a large offset is not in the first block of its record. Secondary data set groups
  are counted as a number: each is one more range a whole-record read visits (the offsets cover the primary range only).
- **`locality-order` (information, never changes the exit code).** A child type that begins, on average, at least one block
  into the record because an earlier sibling type, with its dependents, takes at least one block of every record. The advice
  is to declare the small type first. It is not a defect of the data: whether it matters depends on how often programs read
  the type, which the check cannot see. Confirm with the block counters of a real call (`stats.blocks` in `profile=stats` and
  `DLI_EXPLAIN`, see [Observability](observability.md)): `data_blocks` and `block_span` of the walk of a record before and
  after the reorder.

**Rule of thumb for the schema.** Declare the small, hot child types before the unbounded ones (the history, the
transactions, the log), and keep the types a program reads together in one subtree. Changing the order of the `SEGM`
statements changes the stored keys, so for an existing database it is a
[layout change](#change-the-layout-of-an-existing-database) (unload and reload), not an edit.

## What groups cost and do not change

- A record read whole touches one more range per group. Measure before grouping: `docs/benchmarks.md` has the batch-update
  and dossier cells with and without groups.
- Data set groups apply to HDAM and HIDAM databases. A HALDB database (PHDAM, PHIDAM) has none, and `SEGM ... DSGROUP=` is refused. Secondary indexes and logical relationships are kept on the logical keys, which groups do not change.
- The log, the tables and replication carry the stored keys, so a replica and a backup are laid out as the primary.
