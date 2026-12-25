<!-- SPDX-License-Identifier: Apache-2.0 -->
# 7. Security hardening

## When to use it

Before a server takes production traffic, after a change to its configuration or network, and on a
schedule (quarterly is a fair start). It is a checklist: each item says what to set, why, and how to
see that it holds. For the incidents that follow a failure of one of these items, see [incident
playbooks](incidents.md).

## Prerequisites

* A running server ([install](install.md)) and its configuration file.
* An operator key, to try the checks that need one.
* A person who may approve the changes: some items change who can reach the data.

## Basics

Security here is layers, from the outside in. A failure of one layer should not expose the data, so
each layer is checked on its own:

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/rb-hardening.svg"

<figcaption>Network, TLS, credentials, access profiles, audit and limits, and the host: check each layer without relying on the next</figcaption>
</figure>

What the server does by itself: it keeps only the SHA-256 of an API key, compares keys by their hash, answers a wrong key with 401 after a growing pause per address, creates the data
directory and `master.key` readable by their owner only, serves plain HTTP only on a loopback address, and
refuses plain-text native protocol beyond loopback unless you set `native_plaintext_remote`.
What it cannot do for you is decide who gets which key, which ports are reachable, or how long you keep backups.

## Steps

The example group at the end of each step runs against a scratch server; the checks are commands you can run
on yours.

### 1. Network and TLS

**What to set.** Expose only the ports you serve: 8443 (HTTPS), and 7655 (native) only if clients use it;
switch off what you do not use: leave `native_listen` and `resp_listen` out of the configuration, and in the image
set `OLIVIADB_NATIVE=0` and `OLIVIADB_SQL=0`. Serve other machines over TLS only: set `tls` with a certificate for
the name clients use. Never set `native_plaintext_remote`. Put the ports behind a firewall that lets in only the
networks that need them. Keep the cluster port (7700) of an HA pair reachable only between the nodes and the witness.
If you run the stand-alone DL/I server `oliviadb serve`, keep its `--listen` on a loopback address and
never set `--allow-remote-unauthenticated`: its protocol has
[no authentication](../operations.md#dli-server-tcp). Programs on other machines use `oliviadb-server`
with `dli.programs`.

**Why.** Without TLS, keys and data cross the network in clear text. A listener nobody uses is a surface nobody watches.

**Verify.**

```sh
ss -ltn | grep -E ':(8443|7655|5432|6379|7700)\b'       # what listens (Linux); lsof -nP -iTCP -sTCP:LISTEN on macOS
openssl s_client -connect HOST:8443 -servername HOST </dev/null 2>/dev/null | openssl x509 -noout -subject -enddate
curl -sS --max-time 5 http://HOST:8443/readyz           # plain HTTP to the TLS port must fail
```

The first command lists the listening ports; the second shows the certificate the server presents and its expiry;
the third must fail (plain HTTP on the HTTPS port). The server's log at start says `TLS 1.3`.
The SQL listener takes TLS 1.2 as well, for PostgreSQL clients that have no TLS 1.3; when all of
yours have it, set `"require_tls13": true` in the `sql` section. This must then fail:
`openssl s_client -starttls postgres -tls1_2 -connect HOST:5432 </dev/null`.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, audit the network exposure of our OliviaDB server: list the listening ports
    on the host and map each to a listener in config.json (listen, native_listen, resp_listen, sql). Report ports that
    nothing needs, check that plain HTTP to 8443 fails and that the certificate is valid for the public name, and
    that native_plaintext_remote is not set. Propose the firewall rules; do not apply them without my approval.
    ```

### 2. Credentials

**What to set.**

* API keys of 24 random bytes or more (`openssl rand -hex 24`), kept in files of mode 0600 or in your secret store,
  never in a command line, a log or the repository. The configuration holds only the hash (`oliviadb-server --hash-key`).
* An `id` and an `expires` on **every** key. Alert before expiry ([monitoring](monitoring.md#4-alert-on-the-signals-that-matter)).
* **Separate keys** for the application (`read`, `write`) and for operators (`admin`). Give `admin` to as few keys
  as possible; `memory_audit` (an operator's look at another principal's memory) to even fewer.
* OAuth tokens (`jwt`) where you have an identity provider: the issuer rotates and revokes, the server follows
  ([install, step 3](install.md#3-keys-or-oauth)). `jwks_url` must be `https://`.
* In the image, `OLIVIADB_ADMIN_KEY` only where someone operates, and the generated `/data/api-key`, `/data/admin-key`
  and `/data/sql-password` treated as secrets.

**Why.** A key is a bearer credential: whoever holds it acts as its principal. Short lives and narrow scopes limit what a leak costs.

**Verify.** The application's key is refused by operator routes, an unknown key is refused, and every key has an expiry:

<!-- test: guide-rb-hardening/01-credentials.sh -->
```sh
(umask 077; openssl rand -hex 24 > ops-key; openssl rand -hex 24 > app-key)
cat > config.json <<EOF
{"listen": "127.0.0.1:8080", "dir": "data", "audit_log": "audit.log", "environment": "production",
 "api_keys": [
  {"id": "ops-1", "sha256": "$(oliviadb-server --hash-key - < ops-key)", "tenant": "acme",
   "principal": "ops", "scopes": ["read", "admin"], "expires": "2027-12-31T00:00:00Z"},
  {"id": "app-1", "sha256": "$(oliviadb-server --hash-key - < app-key)", "tenant": "acme",
   "principal": "app", "scopes": ["read", "write"], "expires": "2027-06-30T00:00:00Z"}]}
EOF
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 150); do curl -fsS http://127.0.0.1:8080/readyz >/dev/null 2>&1 && break; sleep 0.2; done
code() { curl -sS -o /dev/null -w '%{http_code}' "$@"; }
echo "application key, /v1/admin/stats: $(code -H "Authorization: Bearer $(cat app-key)" http://127.0.0.1:8080/v1/admin/stats)"
echo "no key, /v1/admin/stats:          $(code http://127.0.0.1:8080/v1/admin/stats)"
echo "wrong key, /v1/admin/stats:       $(code -H 'Authorization: Bearer wrong' http://127.0.0.1:8080/v1/admin/stats)"
echo "operator key, /v1/admin/stats:    $(code -H "Authorization: Bearer $(cat ops-key)" http://127.0.0.1:8080/v1/admin/stats)"
python3 - <<'EOF'
import json
for k in json.load(open("config.json"))["api_keys"]:
    print(k["id"], "expires" in k and "has an expiry" or "NO EXPIRY", "| scopes:", ",".join(k.get("scopes") or k["profiles"]))
EOF
```

```text
application key, /v1/admin/stats: 403
no key, /v1/admin/stats:          401
wrong key, /v1/admin/stats:       401
operator key, /v1/admin/stats:    200
ops-1 has an expiry | scopes: read,admin
app-1 has an expiry | scopes: read,write
```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, audit the credentials of our OliviaDB server: read config.json (never print
    a hash or a key), list every api_keys entry with its id, tenant, principal, scopes and expires, and flag keys without an id
    or an expiry, keys with admin or memory_audit, and expiries within 30 days. Check the key files' modes are 0600 and that
    no key appears in the shell history, the unit file, the repository or the process list. Propose changes; do not
    apply them without my approval.
    ```

### 3. Access profiles and the environment

**What to set.** A schema with **access profiles** for every principal that touches native aggregates ([schemas](../schemas.md)):
each caller sees and changes only what its profile grants, with `fields`, `rows ... where` and `mask`. Run with
`"environment": "production"` (the default): profiles in observe mode are refused and a caller without a profile gets **no data**. Use
`staging` only for rehearsals, where each call a profile would have refused is recorded in the audit log, to see what a profile would
change before enforcing it. Set `"cross_txn": false` (image: `OLIVIADB_CROSS_TXN=0`) if no profile needs a transaction across several
records; `"mcp_data": false` (image: `OLIVIADB_MCP_DATA=0`) to keep native aggregates and DL/I tools out of MCP sessions; `"proposals": false` if you do not use proposals.

**Why.** A key scope (`read`, `write`) says what kind of call; the access profile says which data. Without profiles a `write` key
writes to operational aggregates too (the scope "is not limited to agent memory").

**Verify.** `oliviadb profile check FILE` checks a schema's profiles; the server refuses to start on a profile it cannot enforce
(observe mode in production). Call the API as each principal and confirm it sees only its rows and fields; read the audit log.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, check the access profiles of our OliviaDB server: run oliviadb profile check on the
    schema file, list for each principal in api_keys the profile that applies (and principals that have none), confirm
    environment is "production", and call the API as the application's principal to show that it cannot read another
    tenant's or another principal's records and gets 403 on a write its profile does not grant. Report anything a
    principal can do that its profile does not name.
    ```

### 4. Audit and limits

**What to set.** `audit_log` to a file on a disk the application cannot write, shipped to your log system, rotated with its tools
(`copytruncate`: the server keeps the file open). The server creates it 0600: a shipper of another
account needs it made first (`install -m 0640 -g GROUP /dev/null audit.log`;
[who can read it](../operations.md#the-audit-log)). The audit log holds one line per request: time, protocol, tenant, principal, key
`id`, method, path and status, **never** key material, statement text or values. Keep the standard error too. Leave the **limits** at their
defaults unless you know why: `http_limits` (rates, connections, timeouts, `max_blocking`), `native_limits`, `txn_limits` and the
others bound what one caller can do to the server ([capacity](capacity.md#3-requests-limits-workers-and-the-blocking-pool),
[limits](../limits.md)).

**Why.** The audit log is the evidence of who did what, including the refused requests; the limits keep one caller from
exhausting the rest.

**Verify.** Make a refused request and find its line:

<!-- test: guide-rb-hardening/02-audit.sh -->
```sh
curl -sS -o /dev/null -H 'Authorization: Bearer wrong' http://127.0.0.1:8080/v1/admin/stats || true
tail -n 1 audit.log | python3 -c 'import json,sys; l=json.loads(sys.stdin.read()); print({k: l[k] for k in ("protocol","method","path","status")}); assert l["status"] == 401'
grep -c "$(cat ops-key)" audit.log | sed 's/^/lines holding the operator key: /'
```

```text
{'protocol': 'http', 'method': 'GET', 'path': '/v1/admin/stats', 'status': 401}
lines holding the operator key: 0
```

Known gaps in what the log records (for example, SQL statements are logged by kind and tables, not text) are described in
[the audit log](../operations.md#the-audit-log); an erased person's aggregate key stays readable in it
([incident: erasure](incidents.md#a-person-asks-to-be-erased-or-for-their-data)).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, check the audit trail of our OliviaDB server: audit_log is set and the file grows
    after a request, it is on a disk the application cannot write, it is shipped and rotated with copytruncate, and
    no key appears in it. Make one refused request with a wrong key and show its line (status 401). Then list the
    http_limits, native_limits and txn_limits that are set in config.json and any that differ from the defaults in
    docs/limits.md, with the reason if there is one in a comment or in the change history.
    ```

### 5. The host and the container

**What to set.**

* A **service account** that owns the data directory and nothing else; no login shell.
* The data directory and `master.key` readable by that account only (the server creates them 0700 and 0600; do not loosen them). A directory that exists keeps its mode: the server says at start when
  others can open it, and `chmod -R go= data` closes what an earlier version wrote; the
  data on a local disk, encrypted at rest by the host if your policy requires it. `oliviadb backup --server-dir` copies `master.key` into
  the backup, so a backup is as secret as the server directory
  ([what a backup gives its holder](../operations.md#backup-is-a-secret)).
* In a container: the hardened run line (`--read-only`, `--tmpfs /tmp`, `--cap-drop ALL`, `--security-opt no-new-privileges`, Docker's default
  seccomp profile, never `seccomp=unconfined`), a pinned image version, and a verified image ([the container image](../docker.md#run-it-hardened)).
* Release archives verified against `SHA256SUMS` and their signature before use ([run the server](../run.md)).
* A supervisor that restarts it and a persistent copy of its standard error.

**Verify.**

<!-- test: guide-rb-hardening/03-host.sh -->
```sh
ls -ld data | awk '{print "data directory:", $1}'
ls -l data/master.key | awk '{print "master key:    ", $1}'
test "$(stat -c %a data 2>/dev/null || stat -f %Lp data)" = 700 && echo "data directory is 0700"
test "$(stat -c %a data/master.key 2>/dev/null || stat -f %Lp data/master.key)" = 600 && echo "master.key is 0600"
test "$(stat -c %a ops-key 2>/dev/null || stat -f %Lp ops-key)" = 600 && echo "the operator key file is 0600"
```

```text
data directory: drwx------
master key:     -rw-------
data directory is 0700
master.key is 0600
the operator key file is 0600
```

In a container, the effect of the flags from inside: `docker exec NAME grep -E 'CapEff|CapPrm|NoNewPrivs|Seccomp:' /proc/1/status` shows no capabilities
(all zeros), `NoNewPrivs: 1` and `Seccomp: 2`.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, audit the host of our OliviaDB server: the service account and its shell, the modes of the data
    directory (0700), master.key (0600), config.json and the key files, and whether master.key was moved out of the data
    backups after they were taken). For a container, run the hardened-flag check of docs/docker.md ("What the flags did, from inside") and report CapEff, NoNewPrivs and
    Seccomp. Report deviations and the commands to fix them; apply nothing without my approval.
    ```

### 6. Data, backups and keys

**What to set.** Backups on another disk or site, encrypted, readable and writable by operators only: they hold the keys and the master key, so whoever
holds one reads every tenant's data, and their manifest is not signed ([what a backup gives its holder](../operations.md#backup-is-a-secret)).
Retention no longer than your erasure promise: a backup of the keys taken before an erasure still holds the erased person's key. Restore-test them
([backup and restore](backup-restore.md)). The master key kept apart (moved out of the backup after it is taken). A rehearsed erasure process with two administrators
([incident: erasure](incidents.md#a-person-asks-to-be-erased-or-for-their-data)). The **master key cannot be rotated in place yet**: protect it, and plan
for a move to a new key only through a migration you test.

**Verify.** Last night's backup restores and checks clean; the oldest backup is no older than your promise; `ls -l` of a backup made under `umask 077` shows 0700 directories and 0600 files (`BACKUP.json` is 0644).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, check the backups of our OliviaDB server for security: where they are stored and who can read them
    (modes, ACLs, the site's access list), that master.key was moved out of the data backups, that the oldest backup is within
    our retention promise of N days, and that last night's backup restores into a scratch directory and passes
    oliviadb check --server-dir. Report; do not delete any backup without my approval.
    ```

## What can go wrong

| You see | Cause | Do |
|---|---|---|
| a request with the application's key returns 200 on an operator route | the key has `admin` | remove that scope and reload (`POST /v1/admin/reload`), then [rotate the key](incidents.md#a-key-rotation): it was exposed to more than it needed |
| the server refuses to start on a profile | an observe-mode profile in `production` | enforce it, or run `staging` for the rehearsal |
| native clients cannot connect after you tightened the network | the port or TLS name changed | give them the new address, the CA file and the name |
| a key in the shell history or a log | it was typed in a command line | rotate it now ([key rotation](incidents.md#a-key-rotation)) |

Stop the example server with `kill $(cat oliviadb.pid)`; the runner does it after the group.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, run the whole hardening checklist of docs/runbooks/hardening.md against our OliviaDB server:
    network and TLS, credentials, access profiles and environment, audit and limits, host and container, backups and keys. For
    each item report pass or fail with the command output that shows it (never print a key or a hash), and list the changes
    you propose. Change nothing; I will approve each change.
    ```

## macOS: programs that may load your libraries

The released macOS binaries are signed with Apple's hardened runtime. Three of them carry the
[`disable-library-validation`](https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.security.cs.disable-library-validation)
entitlement, because they load a library you built; no other binary has an entitlement, and the
release fails if the list differs.

| Binary | What it loads | From where |
|---|---|---|
| `oliviadb-dlirun` | your COBOL module and GnuCOBOL's run time | `--module` and `COB_LIBRARY_PATH`, the working directory |
| `oliviadb-server` | your HDAM randomizing routine | `dli.randomizers` of the server's configuration file |
| `oliviadb` | the same, for `oliviadb serve` | `--randomizer NAME=LIB` |

The server and `oliviadb serve` take a library's path only from their configuration file or command
line. A client's request cannot name one: a database definition names a module (`RMNAME=`), which
only selects among the libraries you configured. Write access to those files, or to the
configuration, is code execution as the server's user, so protect them as you protect the binary.

