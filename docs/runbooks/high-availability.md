<!-- SPDX-License-Identifier: Apache-2.0 -->
# 4. High availability

!!! info "OliviaDB Enterprise"
    High availability is part of OliviaDB Enterprise: the `oliviadb-ha-node` command. The open
    `oliviadb-server` has no pair mode. None of the commands on this page is run in CI of the open
    repository: they need the Enterprise binary and three processes. The Enterprise tests run the
    three processes, kill them and cut their links ([high availability](../ha.md), "Checked by Elle").

## When to use it

* You need the service to **keep answering when a machine, its disk or its network fails**, and a
  restore from backup (minutes to hours) is too slow.
* You set up a new pair, replace a node, or do planned maintenance on one machine.

If a single server with a backup is enough, do not run a pair: it is more to operate. A pair does
not replace backups ([backup and restore](backup-restore.md)): a deleted record is deleted on both.

## Prerequisites

* Three machines, or two and a small one for the witness (it keeps a few bytes and answers a few
  messages a second). Below: `node-a` (10.0.0.1), `node-b` (10.0.0.2), `witness` (10.0.0.3); the
  processes talk to each other on port 7700.
* `oliviadb-ha-node` on each, the same version, and your OliviaDB Enterprise licence
  ([licensing](../licensing.md)).
* `openssl`, to make the cluster's certificates; a service manager on each machine.
* One `server.json` (the network API configuration of [install](install.md)) for both data nodes.
* Clients that know **both** nodes' HTTP URLs. A pair serves the HTTP API; native protocol
  listeners are **not** opened by HA nodes ([high availability](../ha.md#the-native-protocol-and-a-pair);
  planned work is tracked in [limits](../limits.md)): do not plan a pair around native clients.

## Basics

Two **data nodes** hold the same data. The **primary** serves reads and writes and ships every
commit to the **standby**. A third process, the **witness**, holds the current *epoch* (which
node is primary) and the primary's *lease*. Because a primary writes only while it holds the
lease, and the witness grants the role to the standby only after that lease has lapsed, two nodes
never take writes at once. A durable write is answered only when the standby has it on disk; if
the standby does not confirm in time, the answer is `504 outcome-unknown`, never "done".

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/rb-ha.svg"

<figcaption>The primary ships commits to the standby over mutual TLS; the witness grants the lease; on a failure the standby becomes primary and the old primary returns as standby</figcaption>
</figure>

**Split-brain guards**, in the order they act:

| Guard | What it prevents |
|---|---|
| The **lease** | a primary writes only while its lease is valid by its own clock (counted from when it *sent* the renewal, minus the drift margin) |
| The **witness grants the role later** | it gives the role to the standby only after the lease has lapsed by the witness's clock plus the margin |
| **Epochs** | a restarted primary takes a new epoch; batches of an older epoch are refused as stale; a standby that hears of a newer epoch asks the witness before believing it |
| **Semi-synchronous shipping** | no acknowledged write exists only on the old primary; there is no automatic switch to asynchronous shipping |
| **Fail-stop on a frozen disk** | a primary whose storage freezes stops writing, lets the lease lapse and exits with status 3; it returns as standby |
| **Mutual TLS** | only processes with a certificate from your cluster CA, named by their id, take part |

Details and the evidence: [high availability internals](../ha-internals.md).

## Steps

Each step ends with an **Ask your agent** box: the same step as an instruction for a coding agent
with the `oliviadb-operate` skill, including how it must check its own work.

### 1. Certificates for the cluster

```sh
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 3650 \
  -subj /CN=oliviadb-ha-ca -addext basicConstraints=critical,CA:TRUE \
  -addext keyUsage=critical,keyCertSign -keyout ca.key -out ca.pem 2>/dev/null
for id in node-a node-b witness; do
  openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -subj "/CN=$id" \
    -keyout "$id.key" -out "$id.csr" 2>/dev/null
  printf 'subjectAltName=DNS:%s\nbasicConstraints=critical,CA:FALSE\nextendedKeyUsage=serverAuth,clientAuth\nsubjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid\n' "$id" > "$id.ext"
  openssl x509 -req -in "$id.csr" -CA ca.pem -CAkey ca.key -CAcreateserial -days 825 \
    -extfile "$id.ext" -out "$id.pem" 2>/dev/null
done
```

The certificates expire (825 days here; the CA 3650). **Rotating the cluster's certificates
without a restart is not built** ([high availability, not built yet](../ha.md#not-built-yet)):
put the expiry in your calendar, and rotate during a maintenance window (step 5).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, make the mutual-TLS certificates for an OliviaDB HA pair: one
    CA (ca.pem, ca.key kept offline), and for each of node-a, node-b and witness a certificate whose
    DNS name is the process id (see "Set up a pair", step 1, in docs/ha.md). Copy ca.pem and each
    process's own .pem and .key to its machine, mode 0600 for keys. Verify with openssl verify
    -CAfile ca.pem NODE.pem, and that the SAN of each certificate is its id. Never print a key.
    ```

### 2. One master key for both data nodes

```sh
(umask 077; head -c 32 /dev/urandom > master.key)
```

The nodes replicate the tenants' keys, wrapped by the master key, so both need the same 32-byte file.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, create the master key for our OliviaDB HA pair once
    ((umask 077; head -c 32 /dev/urandom > master.key)), copy the same file to node-a and node-b with
    mode 0600 over SSH, and compare their SHA-256 sums. Keep a copy apart from the data backups.
    Never print the key.
    ```

### 3. Start the witness, then the nodes

```sh
# on the witness
oliviadb-ha-node --role witness --id witness --listen 10.0.0.3:7700 \
  --peer node-a=10.0.0.1:7700 --peer node-b=10.0.0.2:7700 --state /srv/oliviadb/witness.state \
  --ca ca.pem --cert witness.pem --key witness.key

# on node-a: --initial makes it the first primary
oliviadb-ha-node --role data --id node-a --listen 10.0.0.1:7700 \
  --peer node-b=10.0.0.2:7700 --witness witness=10.0.0.3:7700 --dir /srv/oliviadb \
  --ca ca.pem --cert node-a.pem --key node-a.key \
  --memory --master-key master.key --serve server.json --peer-url https://10.0.0.2:8443 --initial

# on node-b
oliviadb-ha-node --role data --id node-b --listen 10.0.0.2:7700 \
  --peer node-a=10.0.0.1:7700 --witness witness=10.0.0.3:7700 --dir /srv/oliviadb \
  --ca ca.pem --cert node-b.pem --key node-b.key \
  --memory --master-key master.key --serve server.json --peer-url https://10.0.0.1:8443
```

| Switch | Means |
|---|---|
| `--role data\|witness`, `--id` | what the process is, and its id (the DNS name in its certificate) |
| `--listen`, `--peer ID=ADDR`, `--witness ID=ADDR` | the cluster's addresses |
| `--dir` (data), `--state` (witness) | where the node keeps its data; where the witness keeps epoch and lease |
| `--ca`, `--cert`, `--key` | the cluster's mutual TLS |
| `--memory --master-key FILE` | serve agent memory, agent state and native aggregates |
| `--serve CONFIG` | the network API, with that `oliviadb-server` configuration (its `dir` is not used) |
| `--peer-url URL` | the other node's API URL, named to clients in 503 answers |
| `--sql CONFIG` | also serve the SQL projection, on the standby |
| `--initial` | the first start of the first primary **only**; never on a restart |
| `--timing SYNC,LEASE,FAIL,MARGIN` | milliseconds, default `2000,5000,3000,500` |

The node refuses to start unless `t_lease > t_fail + drift_margin`, `t_sync < t_lease` and
`t_lease > 2 * drift_margin`. Shorter times fail over sooner and, on a slow network, more often.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, create systemd units for the OliviaDB HA witness and the two
    data nodes with the command lines of "Set up a pair", step 4, in docs/ha.md: Restart=on-failure
    (a node whose disk fails exits with status 3), --initial only on node-a's first start. Start
    the witness, then node-a, then node-b. Verify: node-a /readyz is 200 and /healthz
    {"status":"ok"}; node-b /readyz is 503 and /healthz {"status":"standby"}. Remove --initial from
    node-a's unit afterwards.
    ```

### 4. Check, and point the load balancer and the clients

| Check | Healthy | Act when |
|---|---|---|
| `/readyz` on each node | 200 on exactly one node | none, or both, answer 200 |
| `/healthz` on each node | `{"status":"ok"}` on the primary, `{"status":"standby"}` on the other | a node does not answer: it is down |
| durable writes | answered 200 | 503 `standby behind: durable writes blocked`: the standby is away or behind; durable writes are refused until it is back |
| `/metrics`, `/v1/admin/stats` on the primary | as for one server ([monitoring](monitoring.md)) | as for one server |

Clients must retry **at least as long as a failover takes** (`t_fail + t_lease + margin`, 5.5 s
with the defaults, 5.7 s measured on one machine with little data, and [longer with more
data](../ha.md#failover-and-failback)): the libraries default to 15 s. Their settings
(`retry_for`, `retries`, the connect limit) are in [high availability](../ha.md#client-settings-for-a-pair).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, verify our OliviaDB pair and wire it up: exactly one node
    answers /readyz 200, the other 503 with /healthz {"status":"standby"}; point the load balancer's
    health check at /readyz; give each client library both nodes' HTTP URLs with a retry time of at
    least 15 s (docs/ha.md, "Client settings for a pair"). Then write a durable fact through the
    primary and read it back through the load balancer.
    ```

### 5. Failover, failback and maintenance

* **Failover is automatic.** After about `t_lease + margin` of silence from the primary, the
  standby serves, with every write the primary acknowledged (as long as the disks
  [keep what they confirmed](../ha.md#lost-log-end)). Writes are refused with 503
  (retryable) for those seconds. Then find out why the primary stopped.
* **The old primary comes back as standby.** Start it as before, **without `--initial`**; it
  catches up (a full snapshot when it lacks too much).
* **Planned maintenance of the primary (failback).** Stop the current primary; the other node takes
  over within the lease; do the work; start the stopped one again as standby. To move the role back,
  repeat the other way round. A forced promotion command is **not built**.
* **Planned maintenance of the standby.** Stop it. The primary then **refuses durable writes**
  until it is back: semi-synchronous shipping guarantees that nothing acknowledged depends on one
  disk. A write sent before the primary notices is answered `504 outcome-unknown`, the later ones
  `503 standby behind`. There is no switch to asynchronous shipping for a `--memory` node yet. Keep the window
  short, outside peak hours.
* **A new or long-absent standby** is sent a snapshot while the primary goes on serving, and
  durable writes are refused (503 `standby behind`) until it has caught up. Do it at a quiet time.
* **A node whose disk freezes** gives up the role and exits with status 3: fix the disk, let the
  service manager start it; it returns as standby.
* **The witness is a single process.** If it is down, the primary keeps its lease while it lasts,
  but no failover can be granted; restart it. A forced promotion command for a lost witness is **not
  built** ([high availability, not built yet](../ha.md#not-built-yet)).

What applications see: `503 unavailable` (retryable, with the `oliviadb-primary` header naming the
node: send again there) and `504 outcome-unknown` (a write committed on the primary but not confirmed
in time: **read before sending it again**; an insert sent again conflicts with 409; REMEMBER is
idempotent per `step_id`, so its 504 is retryable).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, rehearse failover on staging for our OliviaDB pair: write a
    durable fact and note the acknowledged version, stop the primary's service, and time how long
    until the standby's /readyz is 200 (about t_lease + margin with little data, 5.5 s with the
    defaults, and longer with more). Verify the acknowledged fact is on the new primary. Restart the old primary WITHOUT
    --initial, wait until it is the standby, and report. Do this only on staging.
    ```

## What can go wrong

| You see | Cause | Do |
|---|---|---|
| no node, or both, answer `/readyz` 200 | the witness is unreachable, or a node was started with `--initial` twice | check the witness and the cluster ports; never use `--initial` on a restart. Do not "fix" it by deleting state: stop one node, then investigate |
| both nodes' `/healthz` say `standby`, or one says it and the other does not answer | the primary restarted without its standby and waits for it | start the other node with its data directory ([a lost node](../ha.md#a-lost-node)) |
| 503 `standby behind: durable writes blocked` | the standby is away, behind, or resynchronising | bring it back; wait for the snapshot; it is a refusal, nothing was written |
| a node exits with status 3 | its storage froze (I/O error or a checksum failure) | fix the disk, restart; it returns as standby. Check it ([incidents](incidents.md#a-corrupted-file-or-a-failed-recovery)) |
| TLS errors between nodes | a certificate expired, or its DNS name is not the id | reissue it with the right name; the cluster certificates are read at start |
| the node refuses to start on timing | `--timing` breaks `t_lease > t_fail + drift_margin` | give values that satisfy the three rules |
| clients hang on a node that accepts TCP and never answers | the connect limit is the 30 s default | lower it to a few seconds for a pair ([high availability](../ha.md#client-settings-for-a-pair)) |

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, build and test an OliviaDB Enterprise HA pair on staging from
    docs/runbooks/high-availability.md: certificates, the shared master key, the witness and the two
    data nodes under systemd, the load balancer check on /readyz, and a failover rehearsal that
    times the switch, checks that an acknowledged write survived, and brings the old primary back
    as standby. Report each check. Do not run it on production, and never start a node with --initial
    after its first start.
    ```
