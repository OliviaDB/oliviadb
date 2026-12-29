<!-- SPDX-License-Identifier: Apache-2.0 -->
# Java: connect and configure

Make **one client and one `EntityDb` per process** and share them between threads; close the client at
shutdown. A transaction object belongs to the run that got it.

`EntityDb.open` takes an `OliviaDbClient` (HTTPS) or a native transport such as a `NativePool`. Over
HTTPS it checks the server's capabilities, the schema's name and version and the classes' fields when
it opens. Over the native protocol a class is checked at the first node of it that is read.

## Every option of `OliviaDbClient.builder(base or nodes)`

| Option | Default | Effect | When to change it |
|---|---|---|---|
| `apiKey` or `token` | one is required | `Authorization`; a token may be a supplier, asked again shortly before it expires and after a 401 | OAuth or workload identity |
| `tokenSupplier` | none | a function that gives the token, instead of `token`: asked again shortly before a JWT expires and after a 401 | OAuth or workload identity |
| `node` | none | one more node of a high-availability pair | list every node |
| `serverName` | the host of the URL | the name the server's certificate must carry (also of `NativeClient.TlsOptions`) | you connect by an address or through a tunnel; not with `sslContext` |
| `caFile`, `sslContext` | the JDK's trust | the certificates to trust | a private CA |
| `timeout` | 30 s | how long one request may take | shorter than your request deadline |
| `retries` | 3 | rounds over the nodes for a request that was not done | |
| `retryFor` | 15 s | how long such a request is retried at least; longer than a failover | zero leaves the count alone |
| `traceparent` | none | a W3C `traceparent`, or a supplier asked per request | to join your traces |
| `onRetry` | none | told before a request is sent again | count retries |

**A token supplier belongs to the client, never to a request.** The client keeps the token it got until
shortly before it expires, or a 401, and sends it with every request of every thread. A function that
returns the signed-in user's token would send one user's token with another user's request. Give it the
service's own token (a service account). Where the server must see each end user, make one client per
user; over plain HTTP one service key can also send each user's token [on behalf of](../../network-api.md#on-behalf-of-an-end-user).

Give the list of nodes of a high-availability pair to the builder. A request that was not done is sent
again by itself. A write whose answer did not come is another matter: see
[transactions](transactions.md#when-the-answer-is-lost).

`Connect.java`:

<!-- test: guide-model-java-classes/src/main/java/shop/Connect.java -->
```java
package shop;

import com.oliviadb.client.OliviaDbClient;
import java.net.URI;
import java.time.Duration;

public final class Connect {
    public static void main(String[] args) {
        String url = System.getenv().getOrDefault("OLIVIADB_URL", "http://127.0.0.1:8443");
        try (var client = OliviaDbClient.builder(URI.create(url))
                .apiKey(System.getenv("OLIVIADB_API_KEY"))
                .timeout(Duration.ofSeconds(5))
                .retryFor(Duration.ofSeconds(20))
                .onRetry(event -> System.err.println("sent again: " + event))
                .build()) {
            var db = Database.open(client);
            var found = db.repository(Customer.class).find(db.ref(Customer.class, "c1"));
            System.out.println(found.isPresent());
        }
    }
}
```

<!-- test: guide-model-java-classes/07-connect.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) mvn -B -q compile exec:java -Dmain=shop.Connect
```

**Reconnecting.** Over HTTPS the next request connects again, and with every node of a pair listed it
reaches the primary. A `NativePool` connects again and moves between its nodes by itself;
`pool.onReconnect(event -> ...)` is told after every attempt (`slot`, `attempt`, `delay`, `failure`).

**Spans and metrics.** `traceparent(OtelTraceparent.current())` of `oliviadb-otel` sends your current
span with each request, so the server's spans join your trace, with `EntityDb` as with any other
handle. `onRetry` counts retries. The module's client span per request is on the generated `Db`
(`Db.instrument`), not on `EntityDb`: around an `EntityDb` call, start a span of your own
([observability](../../observability.md)).
[Connect](../../connect.md) covers keys, OAuth and TLS on the server's side.

**A warning at open.** With a 0.7.0 server `EntityDb.open` warns that the fields are not checked against
the key's profile, because the server has no capability `catalog.fields`. Everything works; a server
of 0.7.1 checks them.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, configure the OliviaDB client of our service: one client per
    process, the key from the environment, our timeouts and a count of retries, closed on shutdown. Show
    me the code and a run.
    ```
