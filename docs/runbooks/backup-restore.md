<!-- SPDX-License-Identifier: Apache-2.0 -->
# 2. Backup and restore

## When to use it

* Every night, and before any change: an upgrade, a schema change, a manual edit of the data
  directory.
* To prove that a backup works (do it on a schedule, not on the day you need it).
* To move a server to **a new machine**.

To go back to a moment between two backups, you need [point-in-time recovery](pitr.md).

## Prerequisites

* Shell access to the machine as the user that runs the server (the copies keep the keys readable
  by their owner only).
* An operator key (`admin`) if you also want `GET /v1/admin/check` on a running server.
* A place for the backup on **another disk or site**: a backup beside the data survives a
  mistake, not a disk failure.
* For the new machine: the server's configuration file (it is not in the backup) and its
  certificate.

## Basics

The data directory holds three **trees** (`memory/durable`, `memory/session`, `memory/state`:
agent memory, agent state, and the native aggregates, which are your business data), the
per-tenant **keys** (`memory/keys`) and the **master key** (`master.key`) that wraps them. A
tree is a log-structured store: tables never change once written, and a write-ahead log holds
what is not yet in a table. That is why a backup can copy a tree **while the server writes**.

`oliviadb backup --server-dir` copies the trees consistent at one version (every commit acknowledged
before the backup started is in it), then the keys, then the master key, and opens and checks
the copy as it is taken. A backup with problems is recorded as such in `BACKUP.json` and is
refused by `restore`.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/rb-backup.svg"

<figcaption>A full backup while the server runs, a copy to another site, a scratch restore to prove it, and the restore on the new machine</figcaption>
</figure>

!!! info "Full backups only"
    **Incremental backups are not built** (see [operations, backup and
    restore](../operations.md#backup-and-restore-oliviadb-backup-oliviadb-restore): "Not built:
    ... incremental backups"). Every backup is a full copy. To limit the cost, back up to a local
    disk first and copy it away, and use [point-in-time recovery](pitr.md) when you need
    finer recovery points than your backup interval.

## Steps

Each step ends with an **Ask your agent** box: the same step as an instruction for a coding agent
with the `oliviadb-operate` skill, including how it must check its own work.

### 1. A server with something to protect

(The examples need a running server; on yours, skip this step.)

<!-- test: guide-rb-backup/01-server.sh -->
```sh
(umask 077; openssl rand -hex 24 > ops-key)
cat > config.json <<EOF
{"listen": "127.0.0.1:8080", "dir": "data",
 "api_keys": [{"sha256": "$(oliviadb-server --hash-key "$(cat ops-key)")",
               "tenant": "acme", "principal": "ops", "scopes": ["read", "write", "admin"]}]}
EOF
cat > start.sh <<'EOS'
# start.sh [CONFIG [PORT]]: start a server and wait until /readyz answers.
oliviadb-server --config "${1:-config.json}" >> "server-${2:-8080}.log" 2>&1 &
echo $! > "oliviadb-${2:-8080}.pid"; [ "${2:-8080}" = 8080 ] && cp oliviadb-8080.pid oliviadb.pid
for i in $(seq 150); do curl -fsS "http://127.0.0.1:${2:-8080}/readyz" >/dev/null 2>&1 && exit 0; sleep 0.2; done
echo "the server did not start: see server-${2:-8080}.log" >&2; exit 1
EOS
cat > stop.sh <<'EOS'
# stop.sh [PORT]: SIGTERM, then wait until the process is gone.
p="oliviadb-${1:-8080}.pid"; kill "$(cat $p)"
for i in $(seq 150); do kill -0 "$(cat $p)" 2>/dev/null || exit 0; sleep 0.2; done
echo "the server did not stop" >&2; exit 1
EOS
sh start.sh
curl -fsS -H "Authorization: Bearer $(cat ops-key)" -H 'Content-Type: application/json' \
  http://127.0.0.1:8080/v1/memory/remember -d '{"step_id": "s1", "thread": "t1",
  "text": "Ann Lee moved to Lyon.", "entities": ["Ann Lee"],
  "facts": [{"entity": "Ann Lee", "attr": "city", "value": "Lyon"}]}' > /dev/null
```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, start a scratch OliviaDB server on 127.0.0.1:8080 with an operator key, write one
    fact into agent memory, and wait for /readyz. This is only the test bed for the steps below; skip it on a real
    server.
    ```

### 2. Take a full backup

<!-- test: guide-rb-backup/02-backup.sh -->
```sh
oliviadb backup --server-dir data --out backup-1
cat backup-1/BACKUP.json | python3 -c 'import json,sys; b=json.load(sys.stdin); print("problems:", b["problems"]); print("keys:", b["server"]["keys"])'
test "$(ls backup-1)" = "$(printf '0\n1\n2\nBACKUP.json\nFORMAT\nkeys\nmaster.key')" && echo "layout: as documented"
```

```text
tree data/memory/durable (agent memory, durable) -> backup-1/0: 1 tables, 73 entries, last version 117785722846052351
tree data/memory/session (agent memory, session) -> backup-1/1: 1 tables, 1 entries, last version 117785722846052351
tree data/memory/state (native aggregates and agent state) -> backup-1/2: 0 tables, 0 entries, last version 0
keys -> backup-1/keys: 3 files (0 destroyed); master key -> backup-1/master.key
backup of data at version 117785733651300351 in 2 ms
problems: []
keys: 3
layout: as documented
```

(The counts on your system differ.) What the command and its switches mean:

| Part | Means |
|---|---|
| `--server-dir data` | the server's `dir`; in the container image it is `/data/state` |
| `--out backup-1` | the new directory the backup goes to; it must not exist |
| `--link` | hard-link the tables instead of copying them. Fast, but the backup then shares its files with the live data and protects against nothing that damages those files. Use it only for a short-lived local snapshot, never as the backup |
| `--json` | print the report as JSON (for scripts) |
| exit code | 0 done, 3 the command failed (for example the target exists) |

**Verify:** the last line is `backup of data at version N`; `BACKUP.json` lists `problems: []`.
The backup directory is a **secret**: it holds `master.key`, the keys and the data of every
tenant, so whoever holds it can read all of it, and `BACKUP.json` is not signed. Encrypt the
storage, let only operators read and write it, and restore only from places you control
([what a backup gives its holder](../operations.md#backup-is-a-secret)). Run the backup as the
server's user so that the files belong to it.

`oliviadb backup` makes its directories 0700, and `master.key` and the key files 0600; the other
files follow the umask. `oliviadb restore` writes most files and some directories with the umask's
modes too. Run both, and `oliviadb demo`, with `umask 077`:

```sh
(umask 077 && oliviadb backup --server-dir data --out backup-1)
(umask 077 && oliviadb restore --backup backup-1 --server-dir data-restored)
```

Every directory is then 0700 and every file 0600, except the backup's `BACKUP.json`, which stays
0644 inside its 0700 directory. Keep the modes when you copy a backup (`cp -a`, `rsync -a`): a copy
without them can be open to every account of the host.

A nightly job, with the date in the name and 30 days kept (not run in CI):

```sh
umask 077
d=/backup/oliviadb-$(date +%Y%m%d)
oliviadb backup --server-dir /var/lib/oliviadb --out "$d" && oliviadb restore --backup "$d" --verify-only && find /backup -maxdepth 1 -name 'oliviadb-*' -mtime +30 -exec rm -r {} +
```

Mind the [keys and erasure](../operations.md#back-up-and-restore) rule: erasing a person
destroys the person's key, but a backup of the keys taken earlier still holds it. Keep the backups
no longer than your erasure promise allows, and keep the master key apart from the data.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, take a full backup of our OliviaDB server with oliviadb backup --server-dir
    /var/lib/oliviadb --out /backup/oliviadb-$(date +%Y%m%d) while it runs, as the server's user. Do not use --link.
    Verify: the last line is "backup of ... at version N", BACKUP.json has "problems": [], and
    oliviadb restore --backup DIR --verify-only exits 0 (run it again on the copy away). Then schedule it
    nightly and keep 30 days.
    ```

### 3. Copy it away

Copy the whole directory to the other disk or site with a tool that preserves modes
(`rsync -a`, `cp -a`, your object store's client over an encrypted channel). The tables are
checked again by `restore`, so a damaged copy is found when you test it, not when you need it.
Not run in CI: it needs a second place.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, copy the newest backup directory to the second site with rsync -a over SSH (or
    our object store client), then compare the file lists and sizes at both ends. Do not print key files.
    ```

### 4. Verify the backup

`oliviadb restore --backup BACKUP --verify-only` compares every file of the backup with the length
and SHA-256 `BACKUP.json` lists (exit 0, or 3 with the file named), which is cheap enough for every
night. Then restore it into a **new scratch directory** and check that:

<!-- test: guide-rb-backup/03-verify.sh -->
```sh
oliviadb restore --backup backup-1 --server-dir scratch
oliviadb check --server-dir scratch > check.txt
tail -1 check.txt
# Serve the scratch copy on another port and ask the server's own check.
sed 's/8080/8081/; s/"dir": "data"/"dir": "scratch"/' config.json > scratch.json
sh start.sh scratch.json 8081
curl -fsS -H "Authorization: Bearer $(cat ops-key)" http://127.0.0.1:8081/v1/admin/check | grep -o '"result":"[a-z]*"'
curl -fsS -H "Authorization: Bearer $(cat ops-key)" -H 'Content-Type: application/json' \
  http://127.0.0.1:8081/v1/memory/recall -d '{"query": "Where does Ann Lee live?", "budget": 200}' \
  | grep -o 'Ann Lee location: Lyon'
sh stop.sh 8081
```

```text
restored scratch/memory/durable at version 117785733651300351 (0 newer versions left out)
restored scratch/memory/session at version 117785733651300351 (0 newer versions left out)
restored scratch/memory/state at version 117785733651300351 (0 newer versions left out)
restored 3 key files and the master key into scratch
result: clean
"result":"clean"
Ann Lee location: Lyon
```

`--at VERSION` restores an older version than the backup's, as far as the trees kept history.
Without it the backup's own version is restored. `oliviadb check --server-dir` needs the
server stopped (a running one answers `in use`); the second check above is the running
server's own.

A damaged backup is refused, and nothing is left behind. The example flips four bytes in a
copy of a table and restores it (the example is skipped when the data has not been flushed
to a table yet):

<!-- test: guide-rb-backup/04-damaged.sh -->
```sh
cp -r backup-1 backup-bad
f=$(ls backup-bad/0/t-*.sst 2>/dev/null | head -1 || true)
if [ -n "$f" ]; then
  chmod u+w "$f"; printf '\377\377\377\377' | dd of="$f" bs=1 seek=100 conv=notrunc 2>/dev/null
  if oliviadb restore --backup backup-bad --server-dir r-bad 2> err.txt; then echo "restored: wrong"; exit 1; fi
  cat err.txt; test ! -e r-bad && echo "nothing left behind"
else
  echo "no table in this backup yet: the data is still in the write-ahead log"
fi
```

```text
oliviadb restore: backup refused: 0/t-00000001.sst: damaged, its checksum differs from the one the backup wrote. Nothing was restored. --accept-incomplete restores what is there and says what is missing
nothing left behind
```

Make this part of the nightly job: restore last night's backup into a scratch directory,
check it, and delete it.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, verify the newest OliviaDB backup: oliviadb restore --backup BACKUP --server-dir
    into a new scratch directory, oliviadb check --server-dir on it, start a server on it on another port, call GET
    /v1/admin/check and one known read, stop it and delete the scratch directory. It must report "result": "clean".
    If restore says the backup is damaged, say so and stop.
    ```

### Restore to a new machine

This is both the disaster-recovery path and the way to move a server.

1. **On the new machine**, install the same version of OliviaDB ([install](install.md)); do not
   start a server yet. For a restore from an older release, install the release that wrote the
   backup, or the next one ([Upgrading to 0.5.0](../upgrade-0.5.md): a 0.5 binary raises the mark on its first
   start and takes its own backup; keep yours).
2. **Bring the backup** (and your configuration file and certificate, which are not in the
   backup) to the machine.
3. **Restore into the directory the configuration names.** The target must not exist:

    <!-- test: guide-rb-backup/05-new-machine.sh -->
    ```sh
    mkdir machine-b && cp config.json machine-b/ && cp -r backup-1 machine-b/backup
    cd machine-b
    oliviadb restore --backup backup --server-dir data
    sed -i.bak 's/8080/8082/' config.json
    sh ../start.sh config.json 8082
    curl -fsS -H "Authorization: Bearer $(cat ../ops-key)" -H 'Content-Type: application/json' \
      http://127.0.0.1:8082/v1/memory/recall -d '{"query": "Where does Ann Lee live?", "budget": 200}' \
      | grep -o 'Ann Lee location: Lyon'
    curl -fsS -H "Authorization: Bearer $(cat ../ops-key)" http://127.0.0.1:8082/v1/admin/check | grep -o '"result":"[a-z]*"'
    sh ../stop.sh 8082
    cd ..
    ```

   The restore brings the `master.key` and the tenants' keys with the data, so personal data
   is readable on the new machine. A server started with a different master key cannot read it.
4. **Point clients at the new machine** (DNS, the load balancer) once `/readyz` answers and
   `GET /v1/admin/check` says `clean`.
5. **Keep the old machine's data directory** until the new one has served for as long as you
   need to be sure; anything written to the old one after the backup is not in the new one.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, move our OliviaDB server to the new machine: install the same version, copy the
    newest backup, our config.json and the certificate there, run oliviadb restore --backup BACKUP --server-dir
    DIR (DIR is the dir of the configuration and must not exist), start the server, and wait for /readyz. Verify: GET
    /v1/admin/check says clean and a known read returns its data. Do not switch DNS; tell me when it is ready, and
    keep the old data directory.
    ```

### Restoring over a live server

When the same machine restores in place: restore into a new directory, stop the server, swap
the directories, start (the steps of [operations](../operations.md#back-up-and-restore) show
`mv data data.old && mv restored data`), and keep `data.old` until you are sure.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, restore the backup in place: restore into a new directory, run oliviadb check on
    it, stop the server with SIGTERM, move data to data.old and the restored directory to data, start, wait for
    /readyz, run GET /v1/admin/check. Keep data.old.
    ```

## What can go wrong

| You see | Cause | Do |
|---|---|---|
| `oliviadb backup: DIR exists` | the target of `--out` is there | use a new directory |
| `the copy failed its check` naming a tree or a key | the source has damage | stop writing to it, run [`oliviadb check --server-dir`](../operations.md#check-the-storage), use an older backup (see [corrupted file](incidents.md#a-corrupted-file-or-a-failed-recovery)) |
| `key ...: does not open with the master key` | `master.key` in the data directory is not the one the keys were wrapped with | find the right master key before anything else; a server started with the wrong one cannot read personal data |
| `backup refused: FILE: missing` (or `damaged`, or a length) | the backup lost or changed a file after it was taken, or the copy was cut | use another copy; this is why you copy to a second place |
| `this backup was made by 0.6.7 or earlier and lists no files` | an older backup | take a new one; until then see [older backups](../operations.md#older-backups) |
| `not a server's data directory` | `--server-dir` names a path that is not a server's `dir` | give the `dir` of the configuration (`/data/state` in the image) |
| `restore: ... exists` | the restore target exists | restore into a new directory |
| a directory without `BACKUP.json` | an incomplete backup (the copy was interrupted) | it is refused; take another |
| the server will not start on the restored directory with a format message | the binary is older than the data | see [Upgrading to 0.5.0](../upgrade-0.5.md#what-changes-on-disk) |

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, write scripts/backup.sh for our OliviaDB server in
    /var/lib/oliviadb: oliviadb backup --server-dir into /backup/oliviadb-YYYYMMDD, keep 30 days,
    copy to the second site with rsync -a. Then write scripts/verify-backup.sh: restore the newest
    backup into a scratch directory, run oliviadb check --server-dir on it, start a server on it on
    another port, call GET /v1/admin/check and one known read, stop it and delete the scratch
    directory. Run both once and show me the output. Do not print the contents of any key file.
    ```
