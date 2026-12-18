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

## What groups cost and do not change

- A record read whole touches one more range per group. Measure before grouping: `docs/benchmarks.md` has the batch-update
  and dossier cells with and without groups.
- Data set groups apply to HDAM and HIDAM databases. A HALDB database (PHDAM, PHIDAM) has none, and `SEGM ... DSGROUP=` is refused. Secondary indexes and logical relationships are kept on the logical keys, which groups do not change.
- The log, the tables and replication carry the stored keys, so a replica and a backup are laid out as the primary.
