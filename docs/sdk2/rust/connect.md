<!-- SPDX-License-Identifier: Apache-2.0 -->
# Rust: connect and configure

Make **one client and one `EntityDb` per process**; both are cheap to clone or share between threads.

`EntityDb::open` takes an `oliviadb::Client` (HTTPS) or a native connection. Over HTTPS it checks the
server's capabilities, the schema's name and version and the structs' fields when it opens.

## Every option of `Client::builder(urls)`

| Option | Default | Effect | When to change it |
|---|---|---|---|
| `api_key`, `token`, `token_fn`, `token_source` | one is required | `Authorization`; a token function is asked again before the token expires | OAuth or workload identity |
| `ca_file`, `ca_pem` | the built-in web roots | the certificates to trust | a private CA |
| `server_name` (`native::TlsOptions`) | the host connected to | the name the server's certificate must carry, over the native protocol | you connect by an address or through a tunnel |
| `timeout` | 30 s | time for one exchange | shorter than your request deadline |
| `connect_timeout` | 5 s | time to reach a node | |
| `stream_idle` | 60 s | a change stream silent that long is resumed | |
| `retries` | 3 | retries per node of a request that was not done | |
| `retry_for` | 15 s | how long such a request is retried at least; longer than a failover | zero leaves the count alone |
| `max_retry_wait` | 30 s | the longest wait between two tries | |
| `traceparent`, `traceparent_with` | none | a W3C `traceparent` per request | to join your traces |
| `on_request`, `on_retry` | none | told of each request, and before one is sent again | metrics and logs |

**A token function belongs to the client, never to a request.** The client keeps the token it got until
shortly before it expires, or a 401, and sends it with every request of every thread. A function that
returns the signed-in user's token would send one user's token with another user's request. Give it the
service's own token (a service account). Where the server must see each end user, make one client per
user; over plain HTTP one service key can also send each user's token [on behalf of](../../network-api.md#on-behalf-of-an-end-user).

Give the list of nodes of a high-availability pair to the builder. A request that was not done is sent
again by itself. A write whose answer did not come is another matter: see
[transactions](transactions.md#when-the-answer-is-lost).

`src/bin/connect.rs`:

<!-- test: guide-model-rust-classes/src/bin/connect.rs -->
```rust
use oliviadb::model::EntityDb;
use shop::Customer;
use std::time::Duration;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::var("OLIVIADB_URL").unwrap_or_else(|_| "http://127.0.0.1:8443".into());
    let client = oliviadb::Client::builder([url])
        .api_key(&std::env::var("OLIVIADB_API_KEY")?)
        .timeout(Duration::from_secs(5))
        .retry_for(Duration::from_secs(20))
        .on_retry(|event| eprintln!("sent again after {:?}", event.wait))
        .build()?;
    let db = EntityDb::open(client, &shop::schema())?;
    let found = db.repository::<Customer>().find(&db.reference::<Customer>("c1"))?;
    println!("{}", found.is_some());
    Ok(())
}
```

<!-- test: guide-model-rust-classes/07-connect.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) cargo run -q --bin connect
```

**Reconnecting.** Over HTTPS the next request connects again, and with every node of a pair listed it
reaches the primary. A native connection made with `Native::reconnecting_tls` (or
`reconnecting_tcp`, and their `_token` forms) connects again by itself; `on_reconnect` is told of
each attempt.

**Spans and logs.** `traceparent_with` sends your current span with each request, so the server's
spans join your trace. With the crate feature `tracing`, the hooks of `oliviadb::trace` write a
`tracing` event for each request, retry and reconnect (target `oliviadb`, the path without its keys):

```rust
let (request, retry) = (oliviadb::trace::tracing_hook(), oliviadb::trace::tracing_retry_hook());
let builder = builder.on_request(move |e| request(e)).on_retry(move |e| retry(e));
```

`tracing_reconnect_hook` is the same for `on_reconnect`.

[Connect](../../connect.md) covers keys, OAuth and TLS on the server's side, and
[observability](../../observability.md) traces and metrics.

**A warning at open.** With a 0.7.0 server `EntityDb::open` warns that the fields are not checked against
the key's profile, because the server has no capability `catalog.fields`. Everything works; a server
of 0.7.1 checks them.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, configure the OliviaDB client of our service: one client per
    process, the key from the environment, our timeouts and a count of retries. Show me the code and a
    run.
    ```
