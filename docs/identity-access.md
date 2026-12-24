<!-- SPDX-License-Identifier: Apache-2.0 -->
# Identity and access

Every call to OliviaDB is decided by three things that are easy to confuse because their names
overlap: who is calling (a *principal*, in a *tenant*), what kind of call the key allows (its
*scopes*), and what the principal may do to which paths (its *access profile*). This page says what
each is, how they meet, and what the two refusals you will meet first look like. The words are in
the [glossary](glossary.md).

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/identity-access.svg"

<figcaption>The key names a tenant, a principal and scopes. The principal's name selects the access profile</figcaption>
</figure>

## The pieces

| Piece | Where it is set | What it decides |
|---|---|---|
| **Tenant** | the key's `tenant` ([databases](databases.md#the-words)) | whose records: two tenants each have their own `Note/N1` |
| **Principal** | the key's `principal` | who it is. The access profile whose `for service "<name>"` (or `for agent`) is this string applies |
| **Key scopes** | the key's `scopes` list in the server configuration (`profiles` before 0.6.0, still accepted): `read`, `write`, `admin` | the kind of call: `read` reads; `write` also lets the key write (aggregates as well as agent memory; `memory` before 0.6.0, still accepted); `admin` is for operator calls and erasure |
| **Access profile** | the schema: `profile app for service "app" { ... }` | which verb on which path, which fields, which rows, which masks; the unit of a transaction (`txn scope`); how fresh a read is (`consistency`) |

The link between the principal and the profile is the string only: the key's `principal` is
`app`, the schema says `for service "app"`. A principal that no profile names has no access.
The configuration member for the scopes is `scopes`. Before 0.6.0 it was spelled `profiles`, which
still works as a deprecated alias (give one of the two, not both); it never held access profiles.

Instead of repeating the principal and the scopes, a key can **name its access profile**:
`{"sha256": "...", "tenant": "demo", "profile": "writer"}`. The key's principal is the profile's
(`principal` may be left out; one that disagrees is refused at start), and without `scopes` the
key gets `read` when the profile has a reading grant and `write` when it has a writing or `propose`
grant. `admin` is never derived: give it in `scopes`. A profile the schema does not have, or a
`profile` with no `schema` configured, keeps the server from starting.

What a DL/I program may schedule is `dli.programs.grants`, and a PSB that can change data needs
`write` ([grants and scopes](dli-quickstart.md#grants-and-scopes)). A profile `for program` in the
schema also narrows the PSB ([programs under access profiles](operations.md#programs-under-access-profiles)).

A profile is matched by the principal's name alone, in every tenant: keys or tokens of two tenants
whose principal has the same name get the same rights, each on its own tenant's data. Give services
of different tenants different names when their rights differ.

A call must pass both: the scope check and then the access profile. The scope is coarse and
belongs to the key; the access profile is fine and belongs to the principal. A key given a wider scope
does not widen the profile: `write` lets a write be tried; only `insert Note` lets it succeed.

### A key with `write` and without `read`

Such a key writes, and is told nothing stored by the answer of a write: `returning` answers only
the values that the request's `fields` gave, the answer holds no result of `add`, and `as`, which
would put a stored number into the next path, is refused (403). Give a key that needs a counter or a
value back `read` as well, or let the client make its own ids (UUIDv7).

This is not secrecy. A condition of a write (`where`, `after`, `check`, `unchanged`, `if_version`)
succeeds or fails by what is stored, so such a key can find a value out by asking repeatedly, and a
404 or a 409 tells it whether a record exists. Limit what a principal may learn with its access
profile, not with the scope.

One case a mask or a hidden field does not cover, with `read` too: `unchanged` and `if_version`
compare what is stored, so a principal that may `update` a field it does not see in clear can confirm a
guess of its value. Do not grant `update` of a field to a principal that must not learn its value.

`add` also works for a caller with no `get` grant on the node. When the sum does not fit the field, the
refusal (422) names the field and holds no number, but whether it is refused shows the range: a caller
who can choose what it adds can find the stored value. Do not grant `update` of a number to a caller
that must not learn it.

## The two refusals

Both are `403 forbidden`. The text says which check refused. Here three keys share one schema
(`notes.olv`, as in [your first write](first-write.md)): `writer` (principal `app`, scopes `read`
and `write`), `reader` (principal `app`, scope `read` only) and `stranger` (principal `ops`, which
no profile names).

<!-- test: guide-identity/notes.olv -->
```text
schema notes version 1

aggregate Note {
  key id: string(12)
  1 text: string(200)
}

profile app for service "app" {
  get    Note/{id}
  insert Note
  list   Note limit 100
}
```

<!-- test: guide-identity/01-start.sh -->
```sh
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 365 \
  -subj /CN=localhost -addext subjectAltName=DNS:localhost,IP:127.0.0.1 \
  -addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=serverAuth \
  -keyout server.key -out server.pem 2>/dev/null
for k in writer reader stranger; do (umask 077; openssl rand -hex 24 > key-$k); done
h() { oliviadb-server --hash-key "$(cat key-$1)"; }
cat > config.json <<EOF2
{"listen": "127.0.0.1:8443", "dir": "data", "schema": "notes.olv",
 "tls": {"cert": "server.pem", "key": "server.key"},
 "api_keys": [
   {"sha256": "$(h writer)",   "tenant": "demo", "principal": "app", "scopes": ["read", "write"]},
   {"sha256": "$(h reader)",   "tenant": "demo", "principal": "app", "scopes": ["read"]},
   {"sha256": "$(h stranger)", "tenant": "demo", "principal": "ops", "scopes": ["read", "write"]}]}
EOF2
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fsS --cacert server.pem https://localhost:8443/readyz; do sleep 0.2; done
```

Each key tries the same insert:

<!-- test: guide-identity/02-calls.sh -->
```sh
call() {  # key file, then the body
  curl -s --cacert server.pem -H "authorization: Token $(cat key-$1)" -H 'content-type: application/json' \
    -X POST https://localhost:8443/v1/aggregates/Note/N1 -d '{"fields": {"text": "hello"}}' \
    | python3 -c 'import json, sys; r = json.load(sys.stdin); print(r.get("path") or (str(r["status"]) + " " + r["detail"]))'
}
echo "writer:   $(call writer)"
echo "reader:   $(call reader)"
echo "stranger: $(call stranger)"
```

<!-- test: guide-identity/02-calls.out -->
```text
writer:   Note/N1
reader:   403 writes need the write scope (oliviadb.write): give the API key the `write` scope, or the token the oliviadb.write scope
stranger: 403 refused by access profile: principal "ops" has no access profile in the schema (declare `profile NAME for service "ops" { ... }`), so no grant allows insert Note/N1
```

* `writes need the write scope (oliviadb.write)`: the key lacks the scope. Give it
  `write` in `scopes` (server configuration), or the `oliviadb.write` scope in a token.
* `refused by access profile: principal "..." has no access profile in the schema`: the key's scopes
  allow it, but no access profile is declared for the principal; check that `for service "..."` is
  spelled as the key's `principal` (the text gives the declaration to add). When a profile exists and
  lacks the grant, the text names that profile and the verb that no grant allows instead.

Reading the text this way is the quickest diagnosis. `oliviadb profile check FILE` lists what a
profile grants and how each grant is served.

## Switches

| What | Switch |
|---|---|
| A key can read only | `"scopes": ["read"]` in the key's entry |
| A key can write | add `"memory"` |
| Operator calls, erasure, query plans (`?explain=plan`) | add `"admin"` |
| The grants of a principal | `profile NAME for service "PRINCIPAL" { ... }` in the schema |
| One transaction over several records | `txn scope cross` in the profile; the server's `cross_txn: false` refuses it |

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, my call to OliviaDB answers 403. Read the detail text of
    the answer, say which check refused it (the key's scope or the access profile), and show
    the one line of configuration or schema that fixes it, for the narrowest access that still
    works.
    ```
