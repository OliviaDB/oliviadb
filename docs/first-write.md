<!-- SPDX-License-Identifier: Apache-2.0 -->
# Your first write

This is the short way in: a running server, one record type, one write and one read, in about
five minutes and with four ideas to hold. Everything else (tenants, indexes, typed clients,
masking, a second language) is on the [full path](get-started.md), and none of it is needed for
the first write.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/first-write.svg"

<figcaption>Server, schema, one insert, one read</figcaption>
</figure>

The four ideas:

1. **A server** with a data directory (`dir`). Starting it on an empty directory creates the
   database.
2. **A key.** A caller shows an API key; the server keeps only its hash. The key names who is
   calling (its *principal*) and what kind of calls it may make (its *scopes*). The
   [glossary](glossary.md) lists these words, and [Identity and access](identity-access.md) shows how
   they fit.
3. **A schema** in the schema language: the records you store (an *aggregate* with a key and
   typed fields) and an *access profile* for the principal that says which calls it may make.
4. **A path.** Every record has one: `Note/N1`. You write and read records by path.

You need the binaries (`oliviadb`, `oliviadb-server`; [run the server](run.md) shows the container
image, the release archive and building from source), `openssl`, `curl` and `python3`.

## 1. The schema

One record type, `Note`, with a text field. The profile `app` says that the principal `app`
may read a note, list notes and insert one:

<!-- test: guide-first/notes.olv -->
```text
schema notes version 1

aggregate Note {
  key id: string(12)
  text: string(200)
}

profile app for service "app" {
  get    Note/{id}
  insert Note
  list   Note limit 100
}
```

Check it before the server does: `oliviadb schema check notes.olv` and `oliviadb profile check
notes.olv` (the second says how each grant is served). The first also warns that there is no lock
file `notes.lock`: you can ignore that for now; [Write a schema](schemas.md) says what the file is
for and how `oliviadb schema lock` makes it.

!!!tip "A shortcut for your own machine: `oliviadb dev`"
    `oliviadb dev notes.olv` does steps 2 and 3 in one command: it writes a directory
    (`oliviadb-dev/`) with the configuration and a key, adds an access profile for the principal
    `dev` that grants every verb on every type of the schema (a lookup on every ordered index, a search on every aggregate with a text or vector index), prints the address and the key, and
    runs the server on `127.0.0.1` with no TLS. Without a file it uses a one-type `Note` schema.
    `--dir` (the server's working directory: schema, key, configuration, data), `--port` and
    `--no-start` (write the files, start nothing) are its options. The key file and the directory
    are private to your user (0600, 0700). It also writes `notes.lock` beside your `notes.olv`, the
    file `oliviadb schema lock` makes. Run again with no file and the directory's own
    `schema.olv` is used, so `oliviadb dev --dir DIR` restarts what was there. The profile also
    grants `lookup`, `watch`, `search` (text indexes) and `as_of`. A
    schema that has its own profile for the service `dev` gets no added one: that profile alone says
    what the key may do, and the banner names it. It
    refuses to run when `OLIVIADB_ENVIRONMENT` is `production`; it is for development only, and
    the real setup below is what you deploy.

    The calls of steps 3 and 4 then go to plain HTTP, on port 8080 unless `--port` says otherwise,
    with the key of the directory and no certificate:

    ```sh
    curl -fsS -H "authorization: Token $(cat oliviadb-dev/api-key)" -H 'content-type: application/json' \
      -X POST http://127.0.0.1:8080/v1/aggregates/Note/N1 -d '{"fields": {"text": "my first write"}}'
    curl -fsS -H "authorization: Token $(cat oliviadb-dev/api-key)" http://127.0.0.1:8080/v1/aggregates/Note/N1
    ```

## 2. The server

A certificate for `localhost`, an API key and the configuration, then the server. The key's
principal is `app`, the same string as in the schema's `for service "app"`. Its scopes are `read`
and `write`: reading, and writing (called `memory` before 0.6.0, see the
[glossary](glossary.md#key-scope)).

<!-- test: guide-first/01-start.sh -->
```sh
# A certificate for localhost, an API key (the server keeps only its hash), and the configuration.
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 365 \
  -subj /CN=localhost -addext subjectAltName=DNS:localhost,IP:127.0.0.1 \
  -addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=serverAuth \
  -keyout server.key -out server.pem 2>/dev/null
(umask 077; openssl rand -hex 24 > api-key)
cat > config.json <<EOF2
{"listen": "127.0.0.1:8443", "dir": "data", "schema": "notes.olv",
 "tls": {"cert": "server.pem", "key": "server.key"},
 "api_keys": [{"sha256": "$(oliviadb-server --hash-key - < api-key)", "tenant": "demo",
               "principal": "app", "scopes": ["read", "write"]}]}
EOF2
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fsS --cacert server.pem https://localhost:8443/readyz; do sleep 0.2; done
```

To switch it off: `kill $(cat oliviadb.pid)`; the data stays in `data/`, and the next start finds it.

## 3. The first write

<!-- test: guide-first/02-write.sh -->
```sh
curl -fsS --cacert server.pem -H "authorization: Token $(cat api-key)" \
  -H 'content-type: application/json' -X POST https://localhost:8443/v1/aggregates/Note/N1 \
  -d '{"fields": {"text": "my first write"}}' | python3 -c 'import json, sys; r = json.load(sys.stdin); print(r["path"], "written")'
```

<!-- test: guide-first/02-write.out -->
```text
Note/N1 written
```

## 4. The first read

<!-- test: guide-first/03-read.sh -->
```sh
curl -fsS --cacert server.pem -H "authorization: Token $(cat api-key)" \
  https://localhost:8443/v1/aggregates/Note/N1 | python3 -c 'import json, sys; r = json.load(sys.stdin); print(r["path"], r["fields"])'
```

<!-- test: guide-first/03-read.out -->
```text
Note/N1 {'text': 'my first write'}
```

That is a database with one record in it, written through the same checks as any production
call: the key was verified, the principal's access profile granted `insert Note`, the write
committed as one serializable transaction.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, start an OliviaDB server on this machine with a Note
    record type (id and text), one API key for a principal called app, and the profile that
    lets app insert, get and list notes. Insert one note with curl and read it back. Tell me
    which file holds the API key.
    ```

## What comes next

* A call is refused and you do not know why: [Identity and access](identity-access.md) shows the
  two refusals you meet first and what each means.
* Connect an application in Rust, Java, TypeScript or Python with typed code: [the full
  path](get-started.md), from step 2.
* Several record types under one customer, indexes, masking, transactions: [the feature
  tour](tour.md) and [Write a schema](schemas.md).
