# Test hooks: faults per tenant

The paths a ledger must get right are the ones a test cannot reach from outside: the commit is
done but its answer is lost; a writer lands between a read and the commit; the server is
unreachable. A proxy in front of the server sees bytes, not commits, so it cannot tell a request
that never arrived from one that committed. Only the server knows. The test hooks let a test make
the server do these things to **one tenant**, on purpose, once.

They are for tests. A server has them only when all three of these hold, and refuses to start
with `--test-hooks` otherwise:

| Rule | What it means |
| --- | --- |
| The build has the cargo feature `test-hooks` | It is off by default. The Docker image and the release binaries are built without it, so the code is not in them: `oliviadb-server --test-hooks` there stops with `this build has no test hooks`. |
| The start has `--test-hooks` | A command-line flag only. There is no setting for it in the configuration file (an unknown setting is refused), so a configuration copied from a test into production stays safe. |
| The store is ephemeral | `"dir": ":memory:"` with `--ephemeral` ([Testing](testing.md#an-ephemeral-server)). A server whose data stays cannot have them. |

Without the flag the routes below do not exist (404, as any unknown route). With it they need a
key with the `admin` scope. The server logs a warning at start.

```sh
cargo build --release -p oliviadb-server --features test-hooks
target/release/oliviadb-server --config test.json --ephemeral --test-hooks
```

## The faults

```text
POST   /v1/admin/test/faults            { "tenant": "t-42", "fault": "lose-answer", "count": 1 }
DELETE /v1/admin/test/faults?tenant=t-42
GET    /v1/admin/test/requests?tenant=t-42
```

A fault names its tenant and fires for that tenant's requests only; every other tenant is served
as ever. `count` (default 1, at most 1000) is how many times it fires. The `admin` key may belong
to any tenant, the fault's tenant is the one in the body.

| `fault` | What the next requests of the tenant get | Test it proves |
| --- | --- | --- |
| `lose-answer` | A commit (`POST /v1/txn`, or a write of an aggregate under `/v1/aggregates/`) is **done**, and the answer is 504 `outcome-unknown`, not retryable. | The client does not report success, resends under its idempotency key, and shows `OutcomeUnknown` only after the resends fail. |
| `conflict-next-commit` | A commit is refused before it writes: 412 `precondition-failed`, `reason: "changed"`, as when a writer won. Nothing is written. | The retry runs; a declared check still refuses. |
| `before-commit` with `txn` | The transaction in `txn` (`{"ops": [...]}`) is run, as the same caller and under its profile, just before its next commit. The commit then sees what that writer wrote (an `unchanged`, `if_version` or insert of the same key fails as it would in a race). A `txn` the caller may not run answers 500 `test-fault-failed`. | A concurrent write between the read and the commit. |
| `unreachable` with `ms` (at most an hour) | Every request is answered 503 `unavailable`, retryable, **before it is done**. | `Unavailable` (not done), against `OutcomeUnknown` (maybe done). |
| `stop-delivery-after-commit` (`ms` optional) | The change stream (`GET /v1/changes`, and the native protocol's) gives nothing and keeps its position, until the fault is cleared or `ms` has passed; the commits are in it afterwards. A stream started at `now` is not paused. | Event delivery that stops between commit and delivery. |
| `follower-lag` | Refused: 501 `not-implemented`. The server has no follower reads yet (OliviaDB/oliviadb#648), so there is no lag to report. It is refused, not ignored. | |

`DELETE` clears the tenant's faults and its counters. `GET /v1/admin/test/requests` answers
`{"tenant", "requests", "commits", "fired"}`: the round trips and the commits the tenant made since
its reset (the tests of the hooks themselves are not counted), and the faults that fired. Both transports
count, because the hooks act where HTTP and the native protocol enter the same dispatch, so "one request
per business operation" is a check on the server, with no listener in each SDK. A request that is not
served by that dispatch (MCP, the watch and change streams, the console) is not counted.

Every firing is a line of the audit log (`"protocol": "test"`, `"test_fault": "<name>"`) and counts in
`/metrics` as `oliviadb_test_faults_fired_total{fault="<name>"}`; `oliviadb_test_hooks_enabled 1` says the
hooks are on.

## A lost answer, from start to end

The write below is committed and its answer is lost; the client learns what happened by sending it
again under the same idempotency key. With the build above on your `PATH` as `oliviadb-server`
(plain HTTP on a local port, for a trial only):

<!-- test: guide-test-hooks/hooks.olv -->
```text
schema hooks version 1

aggregate Account {
  key id: string(8)
  balance: decimal(18,2)
}

profile app for service "app" {
  get    Account/{id}
  insert Account
  idempotency keep 1d
}
```

<!-- test: guide-test-hooks/00-server.sh -->
```sh
(umask 077; openssl rand -hex 24 > api-key; openssl rand -hex 24 > admin-key)
cat > config.json <<EOF
{"listen": "127.0.0.1:8080", "dir": ":memory:", "schema": "hooks.olv", "api_keys": [
 {"sha256": "$(oliviadb-server --hash-key "$(cat api-key)")", "tenant": "t-42", "principal": "app", "scopes": ["read", "write"]},
 {"sha256": "$(oliviadb-server --hash-key "$(cat admin-key)")", "tenant": "ops", "principal": "operator", "scopes": ["admin"]}]}
EOF
oliviadb-server --config config.json --ephemeral --test-hooks >> server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 150); do curl -fsS http://127.0.0.1:8080/readyz >/dev/null 2>&1 && exit 0; sleep 0.2; done
echo "the server did not start: see server.log" >&2; exit 1
```

<!-- test: guide-test-hooks/10-lose-answer.sh -->
```sh
u=http://127.0.0.1:8080/v1; H='content-type: application/json'
admin="Authorization: Token $(cat admin-key)"; app="Authorization: Token $(cat api-key)"
curl -fsS "$u/admin/test/faults" -H "$admin" -H "$H" -d '{"tenant": "t-42", "fault": "lose-answer"}' >/dev/null
write() {
  curl -sS -o answer.json -w '%{http_code}' "$u/aggregates/Account/A1" -H "$app" -H "$H" \
    -H 'Idempotency-Key: open-A1' -d '{"fields": {"balance": "100.00"}}'
}
test "$(write)" = 504                 # committed, and the answer says the outcome is unknown
grep -q outcome-unknown answer.json
test "$(write)" = 201                 # the same request again: the stored answer (201), nothing written twice
grep -q '"replayed":true' answer.json
curl -fsS "$u/admin/test/requests?tenant=t-42" -H "$admin" \
  | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d["requests"] == 2 and d["fired"] == {"lose-answer": 1}, d'
```

## What they are not

* They are not chaos for a running service. A fault is armed by a test and fires a known number of times.
* `lose-answer` answers 504 on the connection that committed; it does not cut the connection. A client
  that shows `OutcomeUnknown` for a reset connection is tested with a proxy.
* `unreachable` answers 503 before doing the request; it does not refuse the TCP connection.
* The SDK test kits' wrappers (`tenant.lose_next_answers(1)`, `server.answerNextCommitWithOutcomeUnknown()`)
  are OliviaDB/oliviadb#642; until they exist, call the routes above.

The tests are `open/crates/oliviadb-server/tests/test_hooks.rs` (run with `--features test-hooks`) and
`test_hooks_absent.rs` (the default build has no routes).
