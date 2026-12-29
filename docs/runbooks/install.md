<!-- SPDX-License-Identifier: Apache-2.0 -->
# 1. Install and first production setup

## When to use it

You are putting OliviaDB on a machine that applications will depend on: a new installation,
or a new machine for an existing one (for the second case, finish with
[backup and restore](backup-restore.md#restore-to-a-new-machine)). For a try-out on a laptop,
[Run the server](../run.md) is shorter.

## Prerequisites

* A Linux or macOS machine with a local disk that honours `fsync` (not a network file system
  shared by two servers), and enough of it: at least twice the size of the data, see
  [size it](#4-size-it).
* A DNS name for the server and a certificate for it, issued by your own authority or a public
  one. For a trial a self-signed certificate does, as below.
* A decision on who calls the server: API keys, or tokens from your OAuth provider (step 3).
* For the container: Docker or a compatible runtime. For the binary: the release archive
  ([Run the server](../run.md) shows how to verify it).

## Basics

`oliviadb-server` is one process. It serves the network API over HTTPS (port 8443 in the
image), optionally the native protocol (port 7655), MCP for agents, and a read-only web
console. Everything it stores is in one **data directory** (`dir` in its configuration): the
trees that hold agent memory, agent state and native aggregates, the per-tenant keys and the
**master key** (`master.key`) that wraps them. The server reads one JSON **configuration
file**; it keeps only the SHA-256 of each API key, never the key.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/rb-install.svg"

<figcaption>Clients reach the server over TLS; the server keeps everything in one directory; a supervisor probes readiness; backups go elsewhere</figcaption>
</figure>

## Steps

Each step ends with an **Ask your agent** box: the same step as an instruction for a coding agent
with the `oliviadb-operate` skill, including how it must check its own work.

### 1. Choose the form: container or binary

=== "Container"

    ```sh
    docker run -d --name oliviadb -p 127.0.0.1:8443:8443 -p 127.0.0.1:7655:7655 \
      --read-only --tmpfs /tmp:rw,noexec,nosuid,size=64m \
      --cap-drop ALL --security-opt no-new-privileges \
      -e OLIVIADB_NATIVE=1 -e OLIVIADB_DEMO=0 \
      -v oliviadb-data:/data ghcr.io/oliviadb/oliviadb:0.7
    ```

    What each part does: `-p` publishes the HTTPS and native ports; `--read-only` with
    `--tmpfs /tmp` leaves `/data` as the only place the container can write; `--cap-drop ALL` and
    `no-new-privileges` remove privileges the server does not need; `OLIVIADB_NATIVE=1` turns the
    native protocol on; `OLIVIADB_DEMO=0` keeps the demo bank out; `-v oliviadb-data:/data` is the
    volume that holds the data, the certificate and the generated keys. Every variable:
    [the container image](../docker.md#every-variable). Pin the full version (`0.7.1`) in
    production: a minor tag such as `0.7` moves.

    For several keys, OAuth, an audit log or limits you need your own configuration file;
    the image then runs `oliviadb-server --config` directly ([your own
    configuration](../docker.md#your-own-configuration)), with absolute paths into `/data`.

=== "Binary"

    ```sh
    curl -fsSLO https://github.com/OliviaDB/oliviadb/releases/download/v0.7.1/oliviadb-v0.7.1-x86_64-unknown-linux-gnu.tar.gz
    tar -xzf oliviadb-v0.7.1-x86_64-unknown-linux-gnu.tar.gz
    ```

    Verify the archive against `SHA256SUMS` and its signature first ([Run the
    server](../run.md), "Release binaries"). Create a user that owns the data directory and
    nothing else, and put `oliviadb-server` and `oliviadb` on its `PATH`.

**Verify:** `echo test \| oliviadb-server --hash-key -` prints a 64-digit hexadecimal number (the binary
runs), or `docker logs oliviadb` shows `listening on` (the container does).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, install OliviaDB 0.7.1 on this machine as a container with the hardened run
    line (read-only root, tmpfs /tmp, --cap-drop ALL, no-new-privileges, OLIVIADB_NATIVE=1, OLIVIADB_DEMO=0, a named
    volume for /data), or from the verified release archive if there is no container runtime. Pin the full version.
    Verify: docker logs shows "listening on", or echo test | oliviadb-server --hash-key - prints 64 hex digits.
    ```

### 2. TLS and the configuration file

The server serves HTTPS when the configuration has `tls`; without it, plain HTTP is served on
a loopback address only. `tls.cert` is the certificate chain and `tls.key` the private key, both
PEM files; the same pair serves the native protocol (and the Redis-protocol facade, when it is
on). The key file must be readable by the server's user only.

The example makes a self-signed certificate for `localhost` and writes a configuration that
uses it. In production take the certificate from your authority and keep the key where only
the service account reads it.

<!-- test: guide-rb-install/01-start.sh -->
```sh
# A certificate for localhost (production: your authority's chain and key instead).
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 365 \
  -subj /CN=localhost -addext subjectAltName=DNS:localhost,IP:127.0.0.1 \
  -addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=serverAuth \
  -keyout server.key -out server.pem 2>/dev/null
chmod 600 server.key
# Two keys: you keep the keys, the server gets their hashes.
(umask 077; openssl rand -hex 24 > app-key; openssl rand -hex 24 > ops-key)
cat > config.json <<EOF
{"listen": "127.0.0.1:8443", "native_listen": "127.0.0.1:7655", "dir": "data",
 "tls": {"cert": "server.pem", "key": "server.key"},
 "environment": "production", "audit_log": "audit.log",
 "api_keys": [
  {"id": "app-1", "sha256": "$(oliviadb-server --hash-key - < app-key)", "tenant": "acme",
   "principal": "app", "scopes": ["read", "write"]},
  {"id": "ops-1", "sha256": "$(oliviadb-server --hash-key - < ops-key)", "tenant": "acme",
   "principal": "ops", "scopes": ["read", "admin"], "expires": "2027-12-31T00:00:00Z"}]}
EOF
```

Each member of that file:

| Member | Means |
|---|---|
| `listen` | the address of the HTTPS API; use `0.0.0.0:8443` to serve other machines |
| `native_listen` | the native protocol's address (default port 7655), TLS with the same certificate; leave it out to switch the protocol off. Plain text beyond loopback is refused unless `native_plaintext_remote` is true: do not set it |
| `dir` | the data directory; relative paths are taken from the configuration file's directory |
| `tls` | `cert` and `key`, the PEM files |
| `environment` | `production` (the default) refuses access profiles in observe mode and gives a caller without a profile no data; `staging` is for rehearsals |
| `audit_log` | a file that gets one JSON line per request, see [the audit log](../operations.md#the-audit-log) |
| `api_keys[].id` | a name for the key in logs and metrics (never the key) |
| `api_keys[].sha256` | the hash from `oliviadb-server --hash-key - < key-file`; generate keys with `openssl rand -hex 24` or longer |
| `api_keys[].tenant`, `principal` | whose key it is; the principal is the name a schema's access profile is declared for |
| `api_keys[].scopes` | the key's scopes: `read` reads, `write` writes (`memory` is its old name), `admin` is for operator reports and erasure, `memory_audit` for an operator's look at another principal's memory |
| `api_keys[].expires` | an RFC 3339 time after which the key is refused (401); set it on every key you issue |

Give the application a key without `admin`, and keep the operator key (`admin`) for operators.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, write /etc/oliviadb/config.json for OliviaDB: listen on 0.0.0.0:8443 with tls
    from /etc/oliviadb/tls (server.pem chain, server.key readable only by the service account), environment
    production, an audit_log, an application key (read, write) and an operator key (read, admin) each with an id
    and an expires, hashed with oliviadb-server --hash-key. Generate the keys with openssl rand -hex 24, store them
    outside the repository with mode 0600, and never print them. Verify: the server starts, and curl --cacert
    https://HOST:8443/readyz answers 200.
    ```

### 3. Keys or OAuth

For API keys, step 2 is all. To accept tokens from your identity provider instead, or beside
the keys, add a `jwt` member (the issuer's name, the audience, where its signing keys are, and
which claims carry the tenant and the teams):

<!-- test: guide-rb-install/jwt.json -->
```json
"jwt": {"issuer": "https://login.example.com", "audience": "https://oliviadb.example.com/api",
        "jwks_url": "https://login.example.com/.well-known/jwks.json",
        "tenant_claim": "oliviadb_tenant", "teams_claim": "groups"}
```

A token without the tenant claim is refused; with `"default_tenant": "NAME"` it gets that tenant
(`null` is the same as leaving the member out).

**Check** that the server starts with the member added (here to the file of step 2; your
provider's addresses replace the example's before a token can be accepted):

<!-- test: guide-rb-install/01b-jwt.sh -->
```sh
python3 -c 'import json; c = json.load(open("config.json")); c.update(json.loads("{" + open("jwt.json").read() + "}")); json.dump(c, open("config-jwt.json", "w"))'
oliviadb-server --config config-jwt.json >> server.log 2>&1 &
pid=$!
for i in $(seq 150); do curl -fsS --cacert server.pem https://localhost:8443/readyz >/dev/null 2>&1 && break; sleep 0.2; done
curl -fsS --cacert server.pem https://localhost:8443/readyz; echo
kill "$pid"; while kill -0 "$pid" 2>/dev/null; do sleep 0.2; done
```

`jwks_url` is the issuer's key set (`https://`), fetched in the background and refreshed on its
own, so the issuer's key rotation reaches the server without a restart; `jwks_file` is a local
file read again when it changes, and is used instead of `jwks_url`, not with it. The refresh
settings and the metrics to alert on are in
[rotate keys and certificates](../operations.md#rotate-keys-and-certificates). The whole `jwt`
member is read at start: changing it needs a restart.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, add a jwt member to the OliviaDB configuration for our identity provider
    (issuer, audience, jwks_url, tenant_claim, teams_claim), keeping the API keys. Restart the server (jwt is read at
    start). Verify with a token from the provider: the request is accepted for the right tenant, a token with another
    audience is refused with 401, and oliviadb_jwks_expired in /metrics is 0.
    ```

### 4. Size it

| Resource | Decides it | Start with |
|---|---|---|
| Disk | the data, its history (versions kept for reads "as of" a past time), the write-ahead logs, compaction, and a backup if it is on the same disk | at least twice the data, and as much again for a backup kept beside it |
| Memory | one block cache per tree (64 MiB each unless `cache_mb` sets one for all), the recall index (`recall_index_mb`, 256 MiB), the built-in models if on, requests in flight | 2 GiB for a small installation; raise `cache_mb` when the cache misses, see [capacity](capacity.md) |
| CPU | requests, compaction, and the models | two or more cores; the models are the heaviest part |

These are starting points to be changed by watching, not guarantees; how to watch is
in [monitoring](monitoring.md). The limits per connection and per request are in
[limits](../limits.md).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, size this OliviaDB installation: read the data size, free disk and memory, and
    propose cache_mb and recall_index_mb, the disk we need (twice the data, plus a backup), and the CPU. Do not claim
    performance figures. Verify by applying the settings in a staging copy, then reading block_cache hits and misses
    in GET /v1/admin/stats after a typical workload.
    ```

### 5. Start it under a supervisor and check health

Run the server under your service manager and keep its standard error: fatal errors and
panics are written there. A systemd unit:

<!-- test: guide-rb-install/oliviadb.service -->
```ini
[Unit]
Description=OliviaDB server
After=network-online.target

[Service]
User=oliviadb
ExecStart=/usr/local/bin/oliviadb-server --config /etc/oliviadb/config.json
Restart=on-failure
TimeoutStopSec=60
StandardError=journal

[Install]
WantedBy=multi-user.target
```

`User` is the account that owns the data directory; `Restart=on-failure` starts the server
again after a crash (the next start replays the write-ahead log); `TimeoutStopSec` must be
above `shutdown_grace_ms` (default 30000), so that SIGTERM can drain requests before systemd
gives up ([shutting down](../operations.md#shutting-down-sigterm-drains)).

The example starts the server and waits for readiness, never for a fixed time:

<!-- test: guide-rb-install/02-health.sh -->
```sh
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 150); do curl -fsS --cacert server.pem https://localhost:8443/readyz >/dev/null 2>&1 && break; sleep 0.2; done
curl -fsS --cacert server.pem https://localhost:8443/readyz; echo
curl -fsS --cacert server.pem https://localhost:8443/healthz; echo
oliviadb-server --health 127.0.0.1:8443 && echo "probe: healthy"
curl -fsS --cacert server.pem -H "Authorization: Bearer $(cat ops-key)" https://localhost:8443/metrics | grep '^oliviadb_api_keys '
test "$(curl -sS --cacert server.pem -o /dev/null -w '%{http_code}' -H "Authorization: Bearer $(cat app-key)" https://localhost:8443/metrics)" = 403
echo "the application's key cannot read metrics"
```

To try the unit's command before you install the unit, run its `ExecStart` line with your paths
(here the server of this page is stopped first):

<!-- test: guide-rb-install/03-unit.sh -->
```sh
kill "$(cat oliviadb.pid)"; while kill -0 "$(cat oliviadb.pid)" 2>/dev/null; do sleep 0.2; done
cmd=$(sed -n 's/^ExecStart=//p' oliviadb.service | sed -e 's#/usr/local/bin/##' -e 's#/etc/oliviadb/##')
$cmd >> server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 150); do curl -fsS --cacert server.pem https://localhost:8443/readyz >/dev/null 2>&1 && break; sleep 0.2; done
curl -fsS --cacert server.pem https://localhost:8443/readyz; echo
# systemd must wait longer than the server drains (shutdown_grace_ms, 30 seconds by default).
test "$(sed -n 's/^TimeoutStopSec=//p' oliviadb.service)" -gt 30
```

```text
{"status":"ok"}
{"status":"ok"}
probe: healthy
oliviadb_api_keys 2
the application's key cannot read metrics
```

* `GET /readyz` is what a load balancer asks: 200 when the server should get traffic. `GET
  /healthz` is what a supervisor asks: 200 while the process is alive, with `"status":"frozen"`
  when writes are frozen (reads still work). Neither needs a key.
* `oliviadb-server --health HOST:PORT` asks `/readyz` over TLS on the loopback; it is the
  image's `HEALTHCHECK` and works as a Kubernetes `exec` probe. `--plain` asks over plain HTTP.
* `/metrics` needs `admin` (403 otherwise). Prometheus scrapes it with the operator key.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, write a systemd unit for oliviadb-server (service account, Restart=on-failure,
    TimeoutStopSec above shutdown_grace_ms, standard error to the journal), start it, and wait for /readyz rather than
    sleeping. Verify: /readyz and /healthz return 200 {"status":"ok"}, oliviadb-server --health 127.0.0.1:8443
    exits 0, /metrics with the operator key lists oliviadb_api_keys, and the application key gets 403 from /metrics.
    ```

### 6. Make the first backup before any data matters

Take one now and restore it into a scratch directory: [backup and
restore](backup-restore.md). A backup that was never restored is a hope.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, take the first backup of this server with oliviadb backup --server-dir, restore
    it into a scratch directory, run oliviadb check --server-dir on the copy, and delete the copy. Report the last line
    of each command.
    ```

## What can go wrong

| You see | Cause | Do |
|---|---|---|
| `oliviadb-server: fatal: ...` on standard error and exit status 2 | a configuration error (invalid JSON, an unknown profile, two keys with one `id`, an `expires` that is not a timestamp) | read the message; it names the member |
| the server stops naming a store or a port in use | another process holds the data directory or the port | find it with your system's tools; never start two servers on one directory |
| `curl: (60)` certificate problem | the client does not trust the certificate | give it the authority with `--cacert`, or fix the name: the certificate must carry the DNS name or IP the client uses |
| `key store: ... Read-only file system` (container) | a relative `dir` resolved into the read-only configuration directory | use absolute paths into `/data` |
| `/readyz` does not answer yet | the server is replaying the write-ahead log after an unclean stop | wait for `listening on` in the log; `server.log` shows `recovered N commits` |
| 401 with the right key | the key expired, or the configuration was not reloaded | `oliviadb_api_key_expires_in_seconds` in `/metrics`; `POST /v1/admin/reload` |

Stop the example server with `kill $(cat oliviadb.pid)`; the runner does it after the group.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, set up OliviaDB for production on this machine from the
    release archive: a service account, a config.json with TLS from /etc/oliviadb/tls, an
    application key (read, write) and an operator key (read, admin) with an expiry, a systemd
    unit with Restart=on-failure and TimeoutStopSec above shutdown_grace_ms, and a first backup.
    Check each step: wait for /readyz instead of sleeping, confirm that the application key gets
    403 from /metrics, and restore the first backup into a scratch directory and run
    oliviadb check --server-dir on it. Do not put a key in a command line or a log.
    ```
