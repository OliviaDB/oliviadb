<!-- SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial -->
# 2. Connect

A client needs three things: the server's address, an **API key** (or a JWT from your
identity provider, [authentication](network-api.md#authentication)), and trust in the
server's certificate. Step 1 left the key in `api-key` and the certificate in `server.pem`,
for the container and for the binary alike.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/connect.svg"

<figcaption>A client reads the settings from <code>oliviadb.env</code>, connects over TLS with the key, and gets one of these answers</figcaption>
</figure>

## The settings, once

Every later step and program reads these variables:

<!-- test: start/02-env.sh -->
```sh
cat > oliviadb.env <<EOF
export OLIVIADB_URL=https://localhost:8443
export OLIVIADB_KEY=\$(cat $PWD/api-key)
export OLIVIADB_NATIVE_HOST=localhost OLIVIADB_NATIVE_PORT=7655
export OLIVIADB_CA_FILE=$PWD/server.pem
# curl, Python and Node.js trust the certificate through these:
export CURL_CA_BUNDLE=$PWD/server.pem SSL_CERT_FILE=$PWD/server.pem NODE_EXTRA_CA_CERTS=$PWD/server.pem
EOF
```

In a new shell: `. ./oliviadb.env`. A certificate from a public or company CA needs none of
the CA variables.

## Health, the key, a first call

<!-- test: start/03-connect.sh -->
```sh
. ./oliviadb.env
curl -fsS "$OLIVIADB_URL/healthz"        # the process is up: {"status":"ok"}
curl -fsS "$OLIVIADB_URL/readyz"         # it serves (on a high-availability pair: the primary)
# A wrong key is refused with 401 ...
test "$(curl -s -o /dev/null -w '%{http_code}' -H 'Authorization: Token wrong' "$OLIVIADB_URL/v1/aggregates/Customer")" = 401
# ... the right one gets through. Until a schema is deployed (step 4) there is nothing to read:
curl -sS -H "Authorization: Token $OLIVIADB_KEY" "$OLIVIADB_URL/v1/aggregates/Customer"
```

The last call answers 404 with a problem document, the shape of every error:

```json
{"detail":"this server serves no native aggregates (configure a schema that declares some)",
 "retryable":false,"status":404,"title":"not found","type":"https://olivia-db.com/problems/not-found"}
```

`retryable: true` (429, 503) means the request was not done and may be sent again; a 504
`outcome-unknown` means a write may or may not have happened: read before retrying
([errors](network-api.md#routes)).

## The console and the tools

* **Console**: open `https://localhost:8443/console` in a browser and enter the key. It is
  read only: browse data by path, as of a time, and (with an `admin` key) the server's
  statistics and storage check ([the console](docker.md#the-console)).
* **The command line**: `oliviadb` checks and plans schemas (step 4), generates typed
  clients, and works on DL/I stores (`oliviadb check`, `backup`, `restore`, `extract`,
  `load`; [operations](operations.md)). Over the network you use the clients of step 5 or
  `curl` ([HTTP API by example](http-examples.md)).
* **SQL**: the container image also serves a read-only SQL projection on port 5432
  ([SQL projection](sql.md)).

## With your coding agent

With the OliviaDB skills installed ([step 0](get-started.md#step-0-give-your-coding-agent-the-oliviadb-skills)), the agent does this step from one request, and runs the commands above:

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, check that the OliviaDB server is up, that my API key
    is accepted, and write the connection settings to oliviadb.env.
    ```

Next: [databases and tenants](databases.md).
