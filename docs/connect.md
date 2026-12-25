<!-- SPDX-License-Identifier: Apache-2.0 -->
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

## A first call with the native client

The native binary protocol is the way in for services: one TLS connection, typed answers,
the key checked once at the handshake ([protocols](protocols.md)). Install the client of your
language ([step 5](applications.md#install-the-client); here Python, `pip install oliviadb`)
and make a first call:

<!-- test: start/connect.py -->
```python
import os

from oliviadb import OliviaDbError
from oliviadb.native import NativeClient

env = os.environ
host, port, ca = env["OLIVIADB_NATIVE_HOST"], int(env["OLIVIADB_NATIVE_PORT"]), env["OLIVIADB_CA_FILE"]

# A wrong key is refused at the handshake with 401 ...
try:
    NativeClient.connect_tls(host, port, "token", "wrong", ca_file=ca).close()
    raise SystemExit("a wrong key was accepted")
except OliviaDbError as e:
    assert e.status == 401, e

# ... the right one opens the connection. Until a schema is deployed (step 4) there is nothing to read:
with NativeClient.connect_tls(host, port, "token", env["OLIVIADB_KEY"], ca_file=ca) as native:
    try:
        native.get("Customer")
    except OliviaDbError as e:
        print(e.status, e.type, e.retryable)
```

<!-- test: start/03-connect.sh -->
```sh
. ./oliviadb.env
python3 connect.py
```

It prints the answer to the read, a problem with its status, type and whether it may be
retried:

<!-- test: start/03-connect.out -->
```text
404 https://olivia-db.com/problems/not-found False
```

Rust, Java and TypeScript connect the same way ([step 5](applications.md#the-program)). An
AI agent connects through the [MCP server](mcp.md) instead.

## Health checks and HTTP with curl

The same server answers HTTP on `OLIVIADB_URL`: health checks for load balancers and
orchestrators, and every route for tools that have no native client:

<!-- test: start/03b-curl.sh -->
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

## Which way in

The same address, key and certificate serve every protocol ([protocols](protocols.md)). In
order of recommendation:

1. **The native protocol** (port 7655, `OLIVIADB_NATIVE_HOST`, `OLIVIADB_NATIVE_PORT`) through
   the client of your language and its typed code ([client libraries](sdks.md),
   [typed clients](typed-clients.md)): the default for services. **MCP** (`/mcp` on the same
   HTTPS port, or `oliviadb-mcp` over stdio) for AI agents, with agent memory and state through
   it ([MCP server](mcp.md)).
2. **DL/I** for programs written for IMS ([DL/I start](dli-quickstart.md)).
3. **SQL** over the PostgreSQL protocol ([SQL projection](sql.md)) and the **HTTP API**
   (`OLIVIADB_URL`; [HTTP API by example](http-examples.md)), which the checks above use.
4. The Redis facade and the Mem0-compatible routes ([facades](facades.md)).

## The console and the tools

* **Console**: open `https://localhost:8443/console` in a browser and enter the key. It is
  read only: browse data by path, as of a time, and (with an `admin` key) the server's
  statistics and storage check ([the console](docker.md#the-console)).
* **The command line**: `oliviadb` checks and plans schemas (step 4), generates typed
  clients, and works on DL/I stores (`oliviadb check`, `backup`, `restore`, `extract`,
  `load`; [operations](operations.md)). Over the network you use the clients of step 5 (native
  protocol) or, secondarily, `curl` ([HTTP API by example](http-examples.md)).
* **SQL**: the container image also serves the SQL projection on port 5432, read only by default
  ([SQL projection](sql.md)).

## .NET and other TLS clients

The server accepts **TLS 1.3 only** ([network API](network-api.md)). The SQL listener is the
exception: it takes TLS 1.2 too, unless `sql.require_tls13` is set ([SQL projection](sql.md)). A client library that cannot
speak TLS 1.3 cannot connect and fails in its own words. On macOS .NET's `HttpClient` and
`SslStream` use the operating system's SecureTransport, which has no TLS 1.3, and fail with
`AuthenticationException: bad protocol version`; .NET 10 connects when it is run with
`System.Net.Security.UseNetworkFramework=true` (an `AppContext` switch or the `runtimeconfig.json`
setting). To trust the server's own certificate, read the CA file as text:
`X509Certificate2.CreateFromPem(File.ReadAllText(ca))` works where
`X509Certificate2.CreateFromPemFile(ca)` fails for a PEM that holds only a CA certificate. On
Linux and Windows no setting is needed.

## With your coding agent

With the OliviaDB skills installed ([step 0](get-started.md#step-0-give-your-coding-agent-the-oliviadb-skills)), the agent does this step from one request, and runs the commands above:

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, check that the OliviaDB server is up, that my API key
    is accepted, and write the connection settings to oliviadb.env.
    ```

Next: [databases and tenants](databases.md).
