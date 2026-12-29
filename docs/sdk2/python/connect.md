<!-- SPDX-License-Identifier: Apache-2.0 -->
# Python: connect and configure

The model uses the HTTPS client, `OliviaDbClient`. Make **one client and one `EntityDb` per process**
and share them between threads; close the client at shutdown (`with` does it). A transaction object
belongs to the run that got it.

```python
client = OliviaDbClient("https://db.example.com:8443", api_key=key, ca_file="ca.pem")
db = EntityDb.open(client, SHOP)
```

`EntityDb.open` asks the server for its capabilities and layouts and fails when the classes and the
deployed schema differ. Open it at start-up, so that a wrong deployment fails there.

## Every option

| Option | Default | Effect | When to change it |
|---|---|---|---|
| `base_url` | required | the server, or a list with the nodes of a high-availability pair | list every node |
| `api_key` or `token` | one is required | `Authorization`; `token` may be a function, asked again shortly before the token expires and after a 401 | OAuth or workload identity: give a function |
| `ca_file` | the system's trust | the certificate authority to trust | a private CA |
| `timeout` | 30.0 s | how long one request may take | shorter than your own request deadline |
| `retries` | 3 | rounds over the nodes for a request that was not done | |
| `retry_for` | 15.0 s | how long such a request is retried at least; longer than a failover | 0 leaves the count alone |
| `pool_size` | 8 | idle connections kept per node; 0 is one per request | many concurrent threads |
| `traceparent` | none | a W3C `traceparent`, or a function asked per request | to join your traces |
| `on_request` | none | called when a request ends: method, path, status, duration, error | logs, metrics, spans |
| `on_retry` | none | called before a request is sent again | count retries |

**A token function belongs to the client, never to a request.** The client keeps the token it got until
shortly before it expires, or a 401, and sends it with every request of every thread and task. A function that
returns the signed-in user's token would send one user's token with another user's request. Give it the
service's own token (a service account). Where the server must see each end user, make one client per
user; over plain HTTP one service key can also send each user's token [on behalf of](../../network-api.md#on-behalf-of-an-end-user).

A request that was not done (no connection, 429, a retryable 503) is sent again by itself; with
several nodes the client moves to the primary. A write whose answer did not come is another matter:
see [transactions](transactions.md#when-the-answer-is-lost). Redirects are not followed, and a
connection is not reused after 30 s idle.

## Over the native protocol

`NativeClient.connect_tls` and `ReconnectingNativeClient.tls` take `ca_file`, `timeout`, `retries` and
`retry_for` as above, and:

| Option | Default | Effect | When to change it |
|---|---|---|---|
| `server_name` | the host connected to | the name the server's certificate must carry | you connect by an address or through a tunnel |
| `context` | made from `ca_file` or the system's trust | an `ssl.SSLContext` of your own, used as it is with ALPN set | a client certificate or a policy of your own |

## Logs and metrics

A path names keys, so use `event.path_template` for a metric label. `connect.py`, for the classes of
[the model](model.md):

<!-- test: guide-model-python-classes/connect.py -->
```python
import os

from oliviadb import OliviaDbClient, RequestEvent
from oliviadb.model import EntityDb
from shop import SHOP, Customer


def log(event: RequestEvent) -> None:
    if event.path.startswith("/v1/aggregates/"):
        print(event.method, event.status, f"{event.duration * 1000:.0f} ms", event.path)


with OliviaDbClient(
    os.environ.get("OLIVIADB_URL", "http://127.0.0.1:8443"),
    api_key=os.environ["OLIVIADB_API_KEY"],
    timeout=5.0,
    retry_for=20.0,
    pool_size=16,
    on_request=log,
) as client:
    db = EntityDb.open(client, SHOP)
    print(db.repository(Customer).find(db.ref(Customer, "c1")) is not None)
```

<!-- test: guide-model-python-classes/07-connect.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) python3 connect.py
```

[Connect](../../connect.md) covers keys, OAuth and TLS on the server's side.

**A warning at open.** With a 0.7.0 server `EntityDb.open` warns that the fields are not checked against
the key's profile, because the server has no capability `catalog.fields`. Everything works; a server
of 0.7.1 checks them.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, configure the OliviaDB client of our service: one client per
    process, the key from the environment, our timeouts, a metric per request with the path
    template, and close on shutdown. Show me the code and a run.
    ```
