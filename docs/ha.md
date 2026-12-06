<!-- SPDX-License-Identifier: LicenseRef-OliviaDB-Commercial -->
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
* **Readers never see what a failover could lose**: a write becomes visible to others once
  the standby holds it.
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
| `--sql CONFIG` | also serve the SQL projection (on the standby) |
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

## Watch it

| Check | Healthy | Act when |
|---|---|---|
| `/readyz` on each node | 200 on exactly one node | none or both answer 200 |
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

## What applications see

* **503 `unavailable`, `retryable: true`, `Retry-After: 1`**, naming the primary in the
  `oliviadb-primary` header and the `primary` member: the request was not done; send it again,
  to the named node. The client libraries do this by themselves when given every node's URL.
* **504 `outcome-unknown`**, with the `version` of the commit: the write was committed on the
  primary but not confirmed by the standby in time. It may survive or not. Read before
  sending it again (an insert sent again conflicts with 409). REMEMBER is the exception: it
  is idempotent per `step_id`, so its 504 is `retryable: true`.
* **Reads** never show a write that a failover could lose.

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
  cut from both the standby and the witness (it loses its lease and stops).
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

## Limits on the nodes

Each data node serves the network API with the `http_limits` of the configuration given with
`--serve` (connections, request rates, work at a time), exactly as a single `oliviadb-server`
does ([limits](limits.md)); set them in that file. The cluster's own port (7700 above) only
accepts the other processes' mutual TLS certificates.

## Not built yet

* Rotating the cluster's certificates without a restart, and revocation lists.
* A forced promotion command (for a lost witness, or with asynchronous shipping).
* More than one standby; the witness is a single process.

How the pair keeps its guarantees (fencing, resynchronisation, the layout registry, the
evidence and the simulator): [high availability internals](ha-internals.md).
