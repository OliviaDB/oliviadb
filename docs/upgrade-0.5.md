# Upgrading to 0.5.0

0.5.0 changes what it writes in a server's data directory. A 0.4.0 binary that is started on
a directory 0.5.0 has run on cannot tell, and may misread or damage what it finds. This page
is the procedure that makes the way back safe. Read it before the first start of 0.5.0 on a
directory that 0.4.0 (or an earlier version) wrote.

## What changes on disk

* The memory directory's format mark, `data/memory/FORMAT`, is at level **2**. 0.4.0 wrote no
  mark at all, so it neither reads nor refuses one.
* 0.5.0 may write the layouts of aggregates with optional fields (presence bits that an
  earlier build does not read). Any 0.5.x build whose level is lower than the directory's
  refuses to start on it, names the version that wrote it, and changes nothing.
* 0.5.0 raises the level when it first opens the directory, whether or not a schema with
  optional fields is ever used: the rule is simply "a directory 0.5 has run on needs 0.5 or later".

Nothing else in the directory is converted: the trees, the keys and the DL/I store keep their
formats.

## The backup, and asking for the upgrade

The published 0.4.0 cannot protect a directory it wrote, so 0.5.0 makes the protection itself:
**before** it raises the level it takes a backup of the whole server directory (the three trees,
the keys and the master key: the same as `oliviadb backup --server-dir`) and logs where it went.

A start does not upgrade a directory by itself. On a directory that holds data and has no mark, or
a mark below level 2, `oliviadb-server` **refuses to start** and leaves it untouched, so that
a new image started once on a production volume, even by mistake, does not commit the volume to
the new format. The message names both ways to do it on purpose:

```text
data holds data of an earlier version (no mark (0.4.0 or earlier)); this is 0.5.6 (format 2). Starting on it
would raise its format mark, which the earlier version cannot undo, so the server does not do that by
starting. The directory and its mark are untouched. Upgrade it on purpose, with the server stopped:
`oliviadb upgrade --server-dir data --backup data.pre-0.5.6-backup` (takes the backup, then raises the
mark), then start; or start once with --upgrade-format ("upgrade_format": true in the configuration),
which takes the backup first as `oliviadb upgrade` does
```

With `--upgrade-format` (or `"upgrade_format": true`) the first start takes the backup and then raises
the level, and logs where the backup went:

```text
oliviadb-server: upgrade: data had no mark (0.4.0 or earlier); backup of it at version 41872 written to
data.pre-0.5.0-backup (3 tree files checked); the mark is raised to format 2 now. To go back, restore that
backup with the version that wrote the data (docs/upgrade-0.5.md)
```

* The backup is a copy, never hard links to live tables (a damaged live table must not reach it).
  It needs as much free space as the trees take.
* The default place is beside the data directory, `<dir>.pre-<version>-backup` (the version of the
  server that takes it: `data.pre-0.5.0-backup` by 0.5.0, `data.pre-0.5.1-backup` by 0.5.1), on the same file
  system. Name another with `"upgrade_backup": "/path"` in the server configuration; the path
  must not exist.
* If the backup cannot be made (the place exists, no space, a tree cannot be read, the copy
  fails its check), the server **does not start** and the mark stays as it was. The message
  says why. Nothing was changed, so the 0.4.0 binary still starts on the directory.
* Later starts (level 2) need no flag and take no backup. Take the flag out of the configuration
  after the first start, so that the next upgrade is a decision again.

Run it offline instead of at the first start with `oliviadb upgrade`, with the server stopped:

```sh
oliviadb upgrade --server-dir /var/lib/oliviadb --backup /backups/oliviadb-pre-0.5.0
```

It makes the same backup, then raises the mark, and prints both. Start 0.5.0 afterwards.

### Opting out

If you take your own backup of the directory before the upgrade (a file system snapshot, a
copy with `oliviadb backup`), you can skip the automatic one: `"upgrade_without_backup": true`
in the server configuration, or `oliviadb upgrade --server-dir DIR --no-backup`.

A directory written by a newer format is not "nothing to upgrade": `oliviadb upgrade` refuses it, as the server does, names the format and the version that wrote it, and exits non-zero.

**This is dangerous.** The server then raises the level without any copy, logs a warning, and
there is no way back to 0.4.0 except the backup you made yourself. Take that backup first, check
that you can restore it, and remove the setting afterwards.

## Rolling back

Rolling back is a restore of the pre-upgrade backup with the **0.4.0 binary**:

1. Stop 0.5.0.
2. `oliviadb restore --backup data.pre-0.5.1-backup --server-dir data-restored` (with 0.4.0's
   `oliviadb`, or 0.5.0's: the backup is the directory as 0.4.0 left it, without a mark).
3. Point the configuration at `data-restored` and start 0.4.0.

What 0.5.0 wrote after the upgrade is not in the backup: it is lost on a rollback. Keep the
upgraded directory until you have decided; it is untouched by the restore.

**Never start 0.4.0 on the upgraded directory.** It does not know the mark, starts without a
word, and can misread layouts and damage data it cannot understand. This is not refused,
because 0.4.0 has no check to refuse with: only the restore is a safe way back. From 0.5.0
on, every release reads the mark and refuses a directory of a higher level.

## Checking the upgrade

`oliviadb check --server-dir DIR` reports the mark. After the start, `GET /readyz` and
`GET /v1/admin/check` are as for any release ([operations](operations.md#upgrade-a-version)).
`tools/upgrade-test/upgrade.sh 0.4.0 DIR WORK` in the source tree runs the published 0.4.0, then the
build under test, checks the backup, restores it and starts 0.4.0 on the restore.

## Data set groups (optional)

0.5.0 adds data set groups (`docs/storage-layout.md`). A database that declares none is stored as before and needs nothing
done. To give an existing database groups, unload it, define it with the groups and reload it: the layout of a database that
holds data cannot change in place, and opening it with another layout is refused. There is no online regroup.
