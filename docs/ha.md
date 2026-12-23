<!-- SPDX-License-Identifier: Apache-2.0 -->
# High availability

!!! info "OliviaDB Enterprise"
    High availability is part of OliviaDB Enterprise: the `oliviadb-ha-node` command.

With high availability, OliviaDB keeps serving when a machine fails. Two data nodes hold the
same data: the **primary** serves reads and writes and ships every commit to the
**standby**; a small third process, the **witness**, decides who is primary, so two nodes
never both take writes. When the primary dies, its disk fails or its network is cut, the
standby takes over in about six seconds, with every write the primary acknowledged.

## What it gives you

* **No acknowledged write is lost.** A durable write is answered only once the standby has
  it on disk. A write that was committed on the primary but not confirmed in time is
  answered `504 outcome-unknown`, never "done".
* **Automatic failover**: about `t_lease + margin` after the primary falls silent (5.5 s with
  the defaults; 5.7 s measured on one machine), the standby serves.
* **No split brain**: a primary writes only while it holds a lease from the witness; the
  witness grants the role to the standby only after that lease has lapsed.
* **No old reads**: once another node may have taken over, a node answers no read
  ([When a node answers](#when-a-node-answers)).
* **Others never read what a failover could lose**: a durable write becomes visible to other
  principals once the standby holds it ([two exceptions](#what-a-reader-may-see-early)).
* **Reports off the primary**: the SQL projection runs on the standby.

What it does not do: spread data over more than two nodes (that is the multi-Raft plan,
[status](multi-raft.md)), or keep a second standby.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/ha-topology.svg"

<figcaption>Clients know both nodes and move to the one a 503 names; commits go from the primary to the standby over mutual TLS; the witness holds the lease</figcaption>
</figure>

## Set up a pair

You need three machines, or two and a small one for the witness (it keeps a few bytes and
answers a few messages a second), with `oliviadb-ha-node` on each. Below they are `node-a`
(10.0.0.1), `node-b` (10.0.0.2) and `witness` (10.0.0.3); the nodes talk to each other on
port 7700.

**1. Certificates for the cluster.** The three processes authenticate each other with mutual
TLS: one CA, and per process a certificate whose DNS name is the process's id.

```sh
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 3650 \
  -subj /CN=oliviadb-ha-ca -addext basicConstraints=critical,CA:TRUE \
  -addext keyUsage=critical,keyCertSign -keyout ca.key -out ca.pem 2>/dev/null
for id in node-a node-b witness; do
  openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -subj "/CN=$id" \
    -keyout "$id.key" -out "$id.csr" 2>/dev/null
  printf 'subjectAltName=DNS:%s\nbasicConstraints=critical,CA:FALSE\nextendedKeyUsage=serverAuth,clientAuth\n' "$id" > "$id.ext"
  openssl x509 -req -in "$id.csr" -CA ca.pem -CAkey ca.key -CAcreateserial -days 825 \
    -extfile "$id.ext" -out "$id.pem" 2>/dev/null
done
```

Copy `ca.pem` and each process's own `.pem` and `.key` to its machine; keep `ca.key`
offline.

**2. One master key for both data nodes.** The nodes replicate the tenants' keys, wrapped
by the master key, so both need the same 32-byte file:

```sh
(umask 077; head -c 32 /dev/urandom > master.key)
```

**3. The network API's configuration** on each data node: the same file as for a single
`oliviadb-server` ([run the server](run.md)): `listen`, `tls` (the certificate clients see,
not the cluster's), `api_keys` or `jwt`, and optionally `schema` and `audit_log`. The `dir`
member is not used: the node keeps its data in `--dir`.

**4. Start the witness, then the nodes.** Each process runs until it is signalled (SIGTERM
or SIGINT); its standard input may be `/dev/null`, as under systemd. By hand, as below; under
systemd, one unit per process with the command line as `ExecStart=` and
`Restart=on-failure` (a data node whose disk fails exits with status 3 and is started again).
Older builds of `oliviadb-ha-node` stopped when their standard input ended (the enterprise
changelog's "runs until signalled" fix); keep it open for those (`tail -f /dev/null | ...`).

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

| Switch | Meaning |
|---|---|
| `--role data\|witness`, `--id` | what the process is, and its id (the DNS name in its certificate) |
| `--listen`, `--peer ID=ADDR`, `--witness ID=ADDR` | the cluster's addresses |
| `--dir` (data), `--state` (witness) | where the node keeps its data; where the witness keeps epoch and lease |
| `--ca`, `--cert`, `--key` | the cluster's mutual TLS |
| `--memory --master-key FILE` | serve agent memory, agent state and native aggregates |
| `--serve CONFIG` | the network API, with that `oliviadb-server` configuration |
| `--peer-url URL` | the other node's API URL, named to clients in 503 answers |
| `--sql CONFIG` | also serve the SQL projection (on the standby); not with `--memory` |
| `--initial` | on the first start of the first primary only |
| `--timing SYNC,LEASE,FAIL,MARGIN` | milliseconds; default `2000,5000,3000,500` (below) |

These steps were run as written, with loopback addresses, on one machine; OliviaDB Enterprise's
tests (`oliviadb-ha/tests/e2e*.rs`) run the three processes, kill them and cut their links.

**5. Check.** The primary answers `/readyz` 200 and `/healthz` `{"status":"ok"}`; the standby
`/readyz` 503 and `/healthz` `{"status":"standby"}`. Point the load balancer's health check at
`/readyz`, and give clients both URLs.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, write the systemd units and the certificates for an
    OliviaDB HA pair on node-a, node-b and a witness, with our server.json on both nodes.
    Then test failover on staging: kill the primary, time until the standby's /readyz is
    200, check a write acknowledged before the kill is there, and bring the old primary
    back as standby.
    ```

## When a node answers

A primary with a lease from the witness answers at once. When its lease has lapsed (it cannot
reach the witness) it takes no writes, and it sends an answer only if the standby, asked after
the request was done, says that it is still the standby. Only the standby can take over, so its
word shows that no other node had written anything newer.

| What is cut | Reads on the primary |
|---|---|
| the witness is down, the standby is there | answered, each after one question to the standby |
| the primary's link to the witness, the standby took over | refused |
| the primary cut from both | refused |
| the standby's link only | answered (the lease holds) |

A refused read is `503`, retryable. A request that may have written is `504 outcome-unknown`.
The connection is closed after either, and open change streams end. A node waits at most 500 ms
for the standby. The SQL projection follows the same rule; on a primary whose standby is gone
it needs the lease.

This rests on one thing that the software does not check: **two processes never run as the same
standby at once** (a Kubernetes StatefulSet and a systemd unit give this). A standby that was
restarted, replaced or restored is believed again only after the primary has had a lease again:
if it restarts while the witness is away, the primary refuses reads until the witness is back.

A forced promotion by the operator is outside this: the old primary learns of it when it hears
the new one or the witness.

In a rolling upgrade, a primary on 0.6.8 whose standby runs 0.6.7 or earlier refuses reads while
the witness is away. Upgrade the standby first, as for every upgrade.

## Watch it

Without its witness a pair is out of service behind a load balancer: neither node's `/readyz` is
200, so **monitor the witness**. Each node says in its log when the witness stops answering, and
gives `oliviadb_ha_witness_reachable` on `/metrics` (on the primary to the admin profile with the
other metrics; a node that does not serve gives the pair's gauges alone):

```yaml
- alert: OliviaDbWitnessUnreachable
  expr: oliviadb_ha_witness_reachable == 0
  for: 1m
```

| Check | Healthy | Act when |
|---|---|---|
| `/readyz` on each node | 200 on exactly one node | none or both answer 200 |
| `oliviadb_ha_witness_reachable` on `/metrics` of each node | `1` | `0` for a minute: no writes (primary) or no takeover (standby) |
| `/healthz` on each node | `{"status":"ok"}` on the primary, `{"status":"standby"}` on the other | a node does not answer: it is down |
| durable writes | answered 200 | 503 `standby behind: durable writes blocked`: the standby is away or behind; the primary refuses durable writes until it is back |
| `/metrics`, `/v1/admin/stats` on the primary | as for one server ([operations](operations.md#monitor)) | as for one server |

A node whose storage freezes gives up the primary role and exits with status 3 once the
standby has taken over: let the service manager start it again after the disk is fixed; it
comes back as the standby.

## Failover and failback

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/ha-failover.svg"

<figcaption>What happens, with the default timing, between the primary's death and the new primary</figcaption>
</figure>

* **Failover is automatic.** Nothing to do but find out why the primary stopped.
* **The old primary comes back as standby.** Start it as before, without `--initial`; it
  catches up with the new primary (a full transfer when it lacks too much) and then confirms
  new writes again.
* **Failback** (moving the primary role back, for maintenance of the other machine): stop the
  current primary; the other node takes over within the lease; start the stopped one again as
  standby. Writes are refused (503, retryable) for those seconds.
* **Planned maintenance of the standby**: stop it; the primary refuses durable writes until
  it is back (semi-synchronous shipping guarantees that nothing acknowledged depends on one
  disk). There is no switch to asynchronous shipping for a `--memory` node yet.

### A lost node

* **The standby is lost for good** (its disk, its machine). The primary keeps every record.
  After a restart it does not serve until a standby has confirmed them, and before that it
  refuses durable writes. Replace the standby:
    1. Leave the primary's data directory as it is.
    2. On the new machine, or with a new empty `--dir`, start the node under the same `--id`,
       certificate and `--peer`, **without** `--initial`.
    3. It copies the primary's data. The primary answers `/readyz` 200 when the copy is complete.

    There is no way to run a `--memory` node without a standby.
* **The primary is lost** while the standby was still copying (it was new, or the primary had
  just restarted): the standby does not take over, because it may not have every record, and
  it says so in its log. Start the old primary again with its data directory. Never put an
  empty directory in the place of the only node that has the data.

## What applications see

* **503 `unavailable`, `retryable: true`, `Retry-After: 1`**, naming the primary in the
  `oliviadb-primary` header and the `primary` member: the request was not done; send it again,
  to the named node. The client libraries do this by themselves when given every node's URL,
  with the settings below.
* **504 `outcome-unknown`**, with the `version` of the commit: the write was committed on the
  primary but not confirmed by the standby in time. It may survive or not. Read before
  sending it again (an insert sent again conflicts with 409). REMEMBER is the exception: it
  is idempotent per `step_id`, so its 504 is `retryable: true`.
* **Reads** by another principal never show a durable write that a failover could lose
  ([what a reader may see early](#what-a-reader-may-see-early)).
* **503 `not ready: waiting for the standby to confirm the state of this node`** on every
  request, `/readyz` included: the primary restarted (or took over before it had every
  record) and does not know yet what the standby holds, so it serves nothing instead of
  answering that a record it has is absent. It ends when the standby confirms; start the
  standby ([A lost node](#a-lost-node)).

### The native protocol and a pair

A data node started with `--serve CONFIG` serves the **HTTP API**; it does **not** open the native-protocol listener. A
`native_listen` or `native_socket` in the configuration it is given is not served (only
`oliviadb-server` opens them), so a native client cannot connect to a node of a pair at all:
there is no standby that accepts the handshake and then answers 503 to each request. The
native aggregates of the schema are served over HTTP on the primary (`docs/network-api.md`,
"Native aggregates"); their data is replicated like the rest of agent state.

For a pair, give the clients the nodes' **HTTP URLs**. The clients move to the other node on a
503 or a refused connection, as described below. The native clients' reconnecting pool
(Java's `NativePool`) is for `oliviadb-server` nodes behind your own failover (a restart, or
a list of servers where you start the standby yourself): it tries its nodes in order, and
a node that is down is skipped. Whether the native protocol will be served by HA nodes is
tracked in [limits](limits.md); until then do not plan a pair around it.

### Client settings for a pair

Give the client **every node's URL** (or `host:port` for the native protocol), and let it retry
for **at least as long as a failover takes**: `t_fail + t_lease + margin`, 5.5 s with the
defaults and 5.7 s measured, so a client that retries for 10 to 15 s rides out one failover.
The libraries default to that (15 s) and also stop at their count of rounds, whichever ends later:

| Library | Setting | Default |
|---|---|---|
| Python | `OliviaDbClient(urls, retry_for=15, retries=3)` | 15 s, 3 rounds of the nodes |
| TypeScript | `new OliviaDbClient({ baseUrl: urls, retryForMs: 15_000, retries: 3 })` | 15 s, 3 rounds |
| Java | `retryFor(Duration.ofSeconds(15))` and `retries(3)` on the client's builder | 15 s, 3 rounds |
| Rust | `Client::builder(urls).retry_for(Duration::from_secs(15)).retries(3)` | 15 s, 3 rounds |

A node that accepts the connection and never answers (a hung process, a firewall that drops)
is given up after the connect and handshake limit of the native clients (30 s by default;
`timeout` in Python, `timeoutMs` in TypeScript, `CONNECT_TIMEOUT` in Java, `connect_tcp_timeout` in
Rust): lower it for an HA pair, to a few seconds, so the next node is tried soon. A request that
was sent and got no answer is never sent again unless it is a read or a REMEMBER with a
`step_id` (504 `outcome-unknown`, above). If your failover budget is longer than 15 s (a larger
`t_lease`), raise the retry time to match.

## What a reader may see early

Two reads can show a record that a failover then loses:

* **The writer's own principal** reads its durable agent-memory write at once, confirmed by the
  standby or not. After a `504 outcome-unknown`, that principal (every client that
  authenticates as it) can read the record and not find it after a failover.
* **Session-class memory** is asynchronous by design: it is acknowledged and visible to every
  reader before the standby has it.

## Checked by Elle

The guarantees above are checked from the outside: [Elle](https://github.com/jepsen-io/elle)
(Kingsbury and Alvaro, "Elle: Inferring Isolation Anomalies from Experimental
Observations", VLDB 2020), the checker of the Jepsen project, reads the history of a run and
looks for the dependency cycles that a serializable database cannot produce (Adya's anomaly
classes G0, G1a, G1b, G1c, G-single, G2, and lost updates). [Concepts](concepts.md) promises
that every write is a serializable transaction; this is the check that a failover does not
break the promise.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/ha-elle.svg"

<figcaption>The workload runs transactions against the pair while faults move the primary role; elle-cli checks the history</figcaption>
</figure>

How a run works:

* **The workload** (`tools/elle/workload.py` of the core): 8 clients run 2 400 transactions
  over 12 records, each reading and changing 1 to 4 of them in one `POST /v1/txn`, as
  list-append and as rw-register histories.
* **The faults**, one after every 300 transactions, in turn: kill -9 of the primary (a
  supervisor starts it again as the standby), the link between the nodes cut, the primary
  cut from both the standby and the witness (it loses its lease and stops answering).
* **The outcomes** are what the API says: 200 done, 4xx not done, 504 or a lost connection
  unknown. 429 and 503 mean "not done, send it again" ([What applications see](#what-applications-see)),
  so the clients wait out a failover instead of counting it. A client that saw an unknown
  outcome goes on as a new process, as Jepsen does with a crashed one: the unknown
  transaction may still take effect later.
* **elle-cli** (pinned release, checksum verified) checks each history for
  `:serializable` and `:strict-serializable`.

A failover that lost an acknowledged write, showed a write it then lost, or let two nodes
take writes would show up as a cycle or as a read of a value no transaction committed.

**The mutation proof.** The same run on a core built with `tools/elle/mutation.patch` (the
records after the first in a transaction are not validated at commit) must be found invalid:
it shows the setup can see anomalies, so a valid verdict means something.

**Evidence** (2026-12-05, one machine, Apple M-series, elle-cli 0.1.11, default sizes):

| Run | Transactions (ok / fail / unknown) | Faults | Failovers | `:serializable` | `:strict-serializable` |
|---|---|---|---|---|---|
| list-append | 798 / 1 567 / 35 | kill -9 2, link cuts 2, isolations 2 | 4 | valid | valid |
| rw-register | 882 / 1 474 / 44 | kill -9 2, link cuts 2, isolations 2 | 4 | valid | valid |
| list-append, mutated core | 1 020 / 1 311 / 69 | kill -9 3, link cuts 2, isolations 2 | 5 | **invalid**: G2-item, lost-update, incompatible-order | **invalid** |
| rw-register, mutated core | 1 004 / 1 331 / 65 | kill -9 2, link cuts 3, isolations 2 | 4 | **invalid**: lost-update | **invalid** |

What these runs did not cover: no client read from the cut-off primary after the other node
had taken over (the test's front end closes its connections and moves every client), so they
say nothing about the stale reads described above. A run is required to be `:serializable`;
`:strict-serializable` is checked and reported.

Most of the failed transactions are refused preconditions (`412`: another client changed a
record between the read and the commit), which is what 8 clients on 12 records produce.

Run it yourself, in the enterprise repository, with Java 21 or later:

```sh
OLIVIADB_ELLE=1 ./check.sh                 # every check, then Elle and the mutation proof
JAVA=/path/to/java21 sh tools/elle-ha.sh   # Elle on the pair alone
sh tools/elle-ha.sh --mutation             # the mutation proof alone
```

| Switch | Default | Effect |
|---|---|---|
| `OLIVIADB_ELLE` | `0` | `1`: `check.sh` also runs Elle on the pair and the mutation proof |
| `JAVA` | `java` | the JVM for elle-cli; it must be 21 or later |
| `ELLE_TXNS`, `ELLE_CLIENTS`, `ELLE_KEYS` | 2400, 8, 12 | the size of each run |
| `OLIVIADB_ELLE_KEEP` | unset | a directory that keeps the histories |

The nightly workflow of the enterprise repository runs both against the core's main branch;
the core's own nightly runs the same workload on one node (`tools/elle/run.sh`).

!!! agent "Ask your agent"
    ```text
    Run Elle on an OliviaDB HA pair with tools/elle-ha.sh (Java 21), keep the histories in
    ./elle, and tell me how many faults and failovers each run had and Elle's verdict. Then
    run the mutation proof and confirm Elle found its histories invalid.
    ```

## Timing

`--timing SYNC,LEASE,FAIL,MARGIN`, in milliseconds:

| Value | Default | Meaning |
|---|---|---|
| `t_sync` | 2000 | how long a durable write waits for the standby before it is answered 504 |
| `t_lease` | 5000 | the primary's lease; failover happens after it has lapsed |
| `t_fail` | 3000 | silence after which the standby suspects the primary |
| `drift_margin` | 500 | allowance for clocks running at different rates |

The node refuses to start unless `t_lease > t_fail + drift_margin`, `t_sync < t_lease` and
`t_lease > 2 * drift_margin`. Shorter values fail over sooner and fail over more often on a
slow network.

## When a standby catches up

A standby that was away longer than the primary keeps commits for (a restart, a long network
cut, a new standby) is sent the data again as a **snapshot**: every stored version of every
key, streamed from the primary's disk in chunks of about 1 MiB while the primary goes on
serving.

* **Memory stays bounded** on both nodes: at most four chunks in flight beyond what the
  standby has confirmed, and the standby writes what it receives into a new tree as it goes
  (in tests, a 16 MB history moved with at most four 64 KiB chunks held). The size of the
  data decides how long it takes, not how much memory it needs.
* **The window**: until the snapshot is complete, the primary has no up-to-date standby, so
  durable writes wait for it and are refused (503 `standby behind`, retryable) as when the
  standby is away. Plan a new standby, or one that was down for long, outside peak hours.
* **Interruptions**: a stalled transfer is asked for again; one the standby has not mentioned
  for `t_fail` is given up and a restarted standby asks for a new one. Nothing is
  half-installed: the standby switches to the new tree only when the last chunk is in.
* **Overflow**: when writes during a long transfer overflow the primary's buffer, the standby
  finishes behind the buffer and is sent another snapshot; a write load that keeps doing so
  keeps the standby resynchronising, so start such a transfer at a quiet time.

Details: [high availability internals](ha-internals.md), "Resynchronisation".

## A full disk on the standby

A data node needs free space to start: it writes its recovery logs anew. For its peer a
standby without space is a stopped standby, and durable writes are refused (503 `standby
behind`) until it is back:

* **While it follows**, the standby stops with `storage frozen ... No space left on device`.
  Started on the full disk it exits again and names the space it needs.
* **While it copies**, it stays up and is not in step. It does **not** say that the disk is
  full: watch the free space of its volume. If the primary is lost now, it does not take
  over.

Free space or enlarge the volume, then start the standby again. Nothing has to be deleted by
hand in the data directory, and every acknowledged write is kept. Tested on a volume of its
own that was filled up (macOS).

## Limits on the nodes

Each data node serves the network API with the `http_limits` of the configuration given with
`--serve` (connections, request rates, work at a time), exactly as a single `oliviadb-server`
does ([limits](limits.md)); set them in that file. The cluster's own port (7700 above) only
accepts the other processes' mutual TLS certificates.

**Erasure.** After an erasure on a pair the destroyed key remains, wrapped by the master key, in the database
files of both nodes (`{--dir}/ha/keys-N/` with `--memory`), with no time limit in this release. Replacing a
node by an empty one does not remove it, and the master key cannot be rotated. Keep copies and volume
snapshots of these files no longer than your erasure promise.

## Not built yet

* Rotating the cluster's certificates without a restart, and revocation lists.
* A forced promotion command (for a lost witness, or with asynchronous shipping).
* More than one standby; the witness is a single process.

How the pair keeps its guarantees (fencing, resynchronisation, the layout registry, the
evidence and the simulator): [high availability internals](ha-internals.md).
