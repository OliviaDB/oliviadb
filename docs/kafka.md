<!-- SPDX-License-Identifier: Apache-2.0 -->
# Kafka

OliviaDB works with Kafka in both directions. **Into OliviaDB**, the Kafka Connect sink connector
`oliviadb-kafka-connect` (repository `oliviadb-java`, Apache-2.0) writes the records of topics into
aggregates. **Out of OliviaDB**, the same module's source connector (`OliviaDbSourceConnector`)
publishes the [change stream](network-api.md#change-stream-cdc) on topics: one record per change,
the node's path as the key, the change as the value, the stream `position` as the Connect offset.
Delivery is at least once and resumes after the last committed position, also when the stream
drops; the `key` in each change is the same on every copy, so a consumer drops a repeat. The settings are listed under [every option](#every-option). The key's access profile needs a `watch` grant on every path. Tested against a real Apache Kafka 3.9.1 broker and a real server, both connectors also on a Connect
worker in distributed mode (restarted in between), with Kafka's own converters.

## The basics

| Connector | Moves | One record is |
| --- | --- | --- |
| `OliviaDbSinkConnector` | a topic into OliviaDB | a whole node written, or with a tombstone deleted |
| `OliviaDbSourceConnector` | OliviaDB's change stream into topics | one change of one node |

Both run in a Kafka Connect worker, not in the server, and talk to it over HTTPS with an API key.

Use the sink when another system is the source of record for some data and OliviaDB holds the
read side or the working copy: orders from an event stream, customers from a Debezium capture of a
relational database, reference data.

## Install

The connectors are one Maven module, `com.olivia-db:oliviadb-kafka-connect` (Maven Central, from
0.6.0; Java 17 or later, built against the Connect API of Kafka 3.9.0):

```xml
<dependency>
  <groupId>com.olivia-db</groupId>
  <artifactId>oliviadb-kafka-connect</artifactId>
  <version>0.7.1</version>
</dependency>
```

A Connect worker loads a connector from a directory of its `plugin.path` that holds the connector
jar and the jars it needs. That directory is the **plugin archive**
`oliviadb-kafka-connect-<version>-plugin.zip`, attached to each release of the
[`oliviadb-java` repository](https://github.com/OliviaDB/oliviadb-java/releases)
(it holds the connector, `oliviadb-client` and Jackson; the Connect API and the Kafka client are the
worker's own).

Steps:

1. Unzip the archive into a directory of the worker's `plugin.path`:

    ```sh
    unzip oliviadb-kafka-connect-<version>-plugin.zip -d /opt/kafka/plugins
    ```

2. Name that directory in the worker configuration (`config/connect-standalone.properties` or
   `config/connect-distributed.properties`):

    ```properties
    plugin.path=/opt/kafka/plugins
    ```

3. Restart the worker. The two classes are then listed by the Connect REST API:

    ```sh
    curl -s http://localhost:8083/connector-plugins | grep oliviadb
    ```

4. Create the connector: POST its configuration (the `json` examples below, in a file) to the worker,

    ```sh
    curl -s -X POST -H 'Content-Type: application/json' --data @orders-to-oliviadb.json http://localhost:8083/connectors
    ```

    or, for a standalone worker, pass the same keys as a properties file:

    ```sh
    bin/connect-standalone.sh config/connect-standalone.properties orders-to-oliviadb.properties
    ```

The API key reaches the connector through a config provider (`${file:...}` above needs
`config.providers=file` and `config.providers.file.class=org.apache.kafka.common.config.provider.FileConfigProvider`
in the worker configuration) or as plain text in the connector configuration.

### Source: OliviaDB to Kafka

The source connector `com.oliviadb.kafka.connect.OliviaDbSourceConnector` publishes the change
stream; its key's profile needs a `watch` grant on every path:

```json
{
  "name": "shelves-from-oliviadb",
  "config": {
    "connector.class": "com.oliviadb.kafka.connect.OliviaDbSourceConnector",
    "key.converter": "org.apache.kafka.connect.storage.StringConverter",
    "value.converter": "org.apache.kafka.connect.json.JsonConverter",
    "value.converter.schemas.enable": "false",
    "oliviadb.url": "https://oliviadb:8443",
    "oliviadb.api.key": "${file:/etc/oliviadb/secrets.properties:api-key}",
    "oliviadb.source.paths": "Shelf/*",
    "oliviadb.source.topic": "oliviadb.{aggregate}"
  }
}
```

`oliviadb.source.from` (`now`, the default, or `start`) says where a connector with no stored
position begins. The sink's example is in the next section; add `"oliviadb.ca.file":
"/etc/oliviadb/server.pem"` to either when the server's certificate is not in the JVM's trust store.

## A complete example

Orders from a topic become `Order` nodes under their customer, a tombstone deletes one, and the source
connector publishes each change back on a topic. It runs with Docker Compose: the OliviaDB 0.7.1 image
and `apache/kafka:3.9.1`. You need `curl` and `python3` on your machine.

Unzip the plugin archive into `plugins/`, and make a directory `connect/` for the worker's files:

```sh
mkdir -p plugins connect
unzip -q oliviadb-kafka-connect-0.7.1-plugin.zip -d plugins
```

`shop.olv`, the schema. The profile is the connectors' own: what the sink writes and reads, and `watch`
for the source:

```text
schema shop version 1

aggregate Customer {
  key id: string(12)
  1 name: string(80)

  child Order [no: string(12)] unique {
    1 total: decimal(9,2)
  }
}

profile connect for service "connect" {
  get    Customer/{id}/**
  insert Customer
  insert Customer/{id}/Order
  update Customer/{id}/Order/{no}
  delete Customer/{id}/Order/{no}
  watch  Customer/*/Order
}
```

`compose.yaml`:

```yaml
services:
  oliviadb:
    image: ghcr.io/oliviadb/oliviadb:0.7.1
    environment:
      OLIVIADB_SCHEMA: /example/shop.olv
      OLIVIADB_TENANT: acme
      OLIVIADB_PRINCIPAL: connect
      OLIVIADB_TLS_NAME: oliviadb
      OLIVIADB_DEMO: "0"
    ports:
      - "127.0.0.1:8443:8443"
    volumes:
      - ./shop.olv:/example/shop.olv:ro
  kafka:
    image: apache/kafka:3.9.1
    volumes:
      - ./plugins:/opt/kafka/oliviadb-plugins:ro
      - ./connect:/example:ro
    depends_on:
      oliviadb:
        condition: service_healthy
```

`connect/worker.properties`, a standalone worker:

```properties
bootstrap.servers=localhost:9092
plugin.path=/opt/kafka/oliviadb-plugins
offset.storage.file.filename=/tmp/connect.offsets
offset.flush.interval.ms=1000
key.converter=org.apache.kafka.connect.json.JsonConverter
key.converter.schemas.enable=false
value.converter=org.apache.kafka.connect.json.JsonConverter
value.converter.schemas.enable=false
config.providers=file
config.providers.file.class=org.apache.kafka.common.config.provider.FileConfigProvider
```

`connect/sink.properties`. The record's key makes the path, so a tombstone finds its node:

```properties
name=orders-to-oliviadb
connector.class=com.oliviadb.kafka.connect.OliviaDbSinkConnector
topics=orders
oliviadb.url=https://oliviadb:8443
oliviadb.ca.file=/example/server.pem
oliviadb.api.key=${file:/example/secrets.properties:api-key}
oliviadb.path=Customer/{key.customer}/Order/{key.no}
oliviadb.fields=total=value.amount
```

`connect/source.properties`:

```properties
name=orders-from-oliviadb
connector.class=com.oliviadb.kafka.connect.OliviaDbSourceConnector
key.converter=org.apache.kafka.connect.storage.StringConverter
oliviadb.url=https://oliviadb:8443
oliviadb.ca.file=/example/server.pem
oliviadb.api.key=${file:/example/secrets.properties:api-key}
oliviadb.source.paths=Customer/*/Order
oliviadb.source.topic=oliviadb.{aggregate}
oliviadb.source.from=start
```

Start both and run the example:

```sh
docker compose up -d --wait oliviadb
docker compose up -d kafka
```

`run.sh`:

```sh
# The server's certificate and API key, for the worker.
docker compose cp oliviadb:/data/tls/server.pem connect/server.pem
KEY=$(docker compose exec -T oliviadb cat /data/api-key)
printf 'api-key=%s\n' "$KEY" > connect/secrets.properties
chmod 644 connect/server.pem connect/secrets.properties
call() { curl -sS --cacert connect/server.pem --connect-to oliviadb:8443:127.0.0.1:8443 \
  -H "Authorization: Token $KEY" -H 'Content-Type: application/json' "$@"; }

# The topic, and the parent node, which is there before its children are written.
kafka() { docker compose exec -T kafka "$@"; }
until kafka /opt/kafka/bin/kafka-topics.sh --bootstrap-server localhost:9092 --list >/dev/null 2>&1; do sleep 1; done
kafka /opt/kafka/bin/kafka-topics.sh --bootstrap-server localhost:9092 --create --topic orders >/dev/null
call -o /dev/null -w 'customer: %{http_code}\n' https://oliviadb:8443/v1/aggregates/Customer/c1 -d '{"fields":{"name":"Ann"}}'

# One Connect worker with both connectors, then four records: two orders, a change and a tombstone.
docker compose exec -d kafka /opt/kafka/bin/connect-standalone.sh \
  /example/worker.properties /example/sink.properties /example/source.properties
printf '%s\n' \
  '{"customer":"c1","no":"o-1"}|{"amount":"10.00"}' \
  '{"customer":"c1","no":"o-2"}|{"amount":"20.00"}' \
  '{"customer":"c1","no":"o-1"}|{"amount":"12.50"}' \
  '{"customer":"c1","no":"o-2"}|NULL' |
  kafka /opt/kafka/bin/kafka-console-producer.sh --bootstrap-server localhost:9092 --topic orders \
    --property parse.key=true --property 'key.separator=|' --property null.marker=NULL

# What the sink wrote.
status() { call -o /dev/null -w '%{http_code}' "https://oliviadb:8443/v1/aggregates/Customer/c1/Order/$1"; }
until call https://oliviadb:8443/v1/aggregates/Customer/c1/Order/o-1 | grep -q '"total":"12.50"' &&
  [ "$(status o-2)" = 404 ]; do sleep 1; done
echo "o-1: 12.50, o-2: deleted"

# What the source published.
kafka /opt/kafka/bin/kafka-console-consumer.sh --bootstrap-server localhost:9092 --topic oliviadb.Customer \
  --from-beginning --max-messages 4 --timeout-ms 60000 2>/dev/null |
  python3 -c 'import json, sys
for line in sys.stdin:
    change = json.loads(line)
    print(change["op"], change["path"], (change.get("after") or {}).get("total", ""))'
```

It prints:

```text
customer: 201
o-1: 12.50, o-2: deleted
insert Customer/c1/Order/o-1 10.00
insert Customer/c1/Order/o-2 20.00
replace Customer/c1/Order/o-1 12.50
delete Customer/c1/Order/o-2
```

`docker compose down -v` removes it all. In a distributed worker the same properties are the `config`
object of the JSON examples on this page.

## A wrong setting

Kafka Connect's `PUT /connector-plugins/<class>/config/validate` reports a wrong setting against its
name, and `POST /connectors` answers 400 with the same list: no `oliviadb.path` and no per-topic
path, an `oliviadb.url` that is not http(s), an unknown `oliviadb.source.from`, a delete field
without its value, a bad field mapping.

## How a record becomes a write

The connector maps each record to a path and fields from its configuration, then sends one request:

| Record | Request | Result |
|---|---|---|
| a value | `PUT /v1/aggregates/<path>` with `{"fields": {...}}` | insert (201) or whole-node replacement (200), see [Your first request](network-api.md#your-first-request) |
| a null value (tombstone), or a value whose marker field equals the configured text | `DELETE /v1/aggregates/<path>` | the node and everything below it; 404 (already gone) counts as done |

The path comes from a template such as `Customer/{value.customer}/Order/{value.no}` (`{key}`,
`{key.a.b}`, `{value.a.b}`, `{topic}`; each substituted value is encoded as one key part). The fields
come from a mapping `total=value.amount,placed=value.created_at`, or are every top-level field of the
value. The schema's field types take the text forms a JSON client sends: decimals and timestamps as
text.

A tombstone has no value, so its node can only be found by a template that uses `{key}`,
`{key.a.b}` and `{topic}`, never `{value...}`, which is why the example below builds the path from a
structured key. With `oliviadb.delete.on.null` true (the default) and a template that reads
`{value...}` the connector logs a warning at start, and a tombstone fails the task (or, with a
dead-letter queue, goes there and deletes nothing) with an error that names it. For a path built from
the value, delete with a marker in the value: `oliviadb.delete.field` and `oliviadb.delete.value`
(for example Debezium's `op` and `d`).

<!-- the connector's README lists every key -->

```json
{
  "name": "orders-to-oliviadb",
  "config": {
    "connector.class": "com.oliviadb.kafka.connect.OliviaDbSinkConnector",
    "topics": "orders",
    "key.converter": "org.apache.kafka.connect.json.JsonConverter",
    "key.converter.schemas.enable": "false",
    "value.converter": "org.apache.kafka.connect.json.JsonConverter",
    "value.converter.schemas.enable": "false",
    "oliviadb.url": "https://oliviadb:8443",
    "oliviadb.api.key": "${file:/etc/oliviadb/secrets.properties:api-key}",
    "oliviadb.path": "Customer/{key.customer}/Order/{key.no}",
    "oliviadb.fields": "total=value.amount,placed=value.created_at",
    "errors.tolerance": "all",
    "errors.deadletterqueue.topic.name": "orders-dlq"
  }
}
```

The API key's profile needs the grants the writes use: `insert` and `update` (covering every field
the record sets) and `delete` on the aggregates written ([schema language](schema-language.md)).
Give the connector a profile of its own for a service.

## Delivery and idempotency

Kafka Connect delivers at least once. The sink's writes are idempotent by their nature: a `PUT`
writes the whole node, so a record applied again leaves the same node, and the batch a worker
delivers again is applied from its first record in order. Put the records of one node in one
partition (key them by the node's key) so that Kafka's order is the order of the writes.

What is **not** there: an idempotency key on the sink's aggregate writes. The server honours
`Idempotency-Key` on them ([Idempotency keys](schema-language.md#idempotency-keys)), but the connector
sends none, so a write whose answer was lost is repeated rather than recognised, and each repeat writes a new version of the node (same content; the `as_of` history
grows). Writes of an aggregate by key, with the version check of the typed clients, are the way to
refuse a stale record; the connector does not do it. Exactly once is not offered.

Kafka Connect creates the dead-letter topic with three replicas. On a cluster with fewer brokers, such
as a single local one, the task fails at start with `Could not initialize dead letter queue` until you add
`"errors.deadletterqueue.topic.replication.factor": "1"` (or your number of brokers) to the connector's
configuration.

A record the mapping or the server refuses (a missing placeholder, 422, 409) fails the task and names
topic, partition and offset; with `errors.tolerance=all` and a dead-letter queue the record goes
there. A child written before its parent is refused: order the topics, or put parent and child in
one topic and one partition.

## Tested

The connector's tests (`oliviadb-java`, module `oliviadb-kafka-connect`): the mapping, the task
against the documented routes in memory (order, replay, 404 on delete, retry of 503 and 429, a
refused record), and a real Apache Kafka 3.9.1 broker in a container (produce, consume, convert with
Kafka's own converters, write, replay twice) against an in-memory server and against a real
`oliviadb-server`. Both connectors were also run on a Connect worker in distributed mode (`apache/kafka:3.9.1`,
0.6.10 plugin archive): the sink wrote, replaced and deleted nodes, the source published the
changes, and after a restart of the worker the source went on without repeating them.
The converters tested are Kafka's own (JSON and string). Delivery is at least once. The complete example
above was run as written with the 0.7.0 image and `apache/kafka:3.9.1`.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, set up the OliviaDB Kafka Connect sink for our "orders" topic:
    a profile for the connector that may insert, update and delete Customer/{id}/Order, a connector
    configuration that builds the path from the record's key (customer and number, so the tombstone can delete) and maps its amount and date to
    fields, and a script that produces five records (one update, one tombstone), redelivers the batch
    and shows the nodes are unchanged by the redelivery. Run it against a local Kafka and server.
    ```

## Every option

The sink, `com.oliviadb.kafka.connect.OliviaDbSinkConnector`:

| Key | Meaning | Default |
|---|---|---|
| `oliviadb.url` | the server's base URL | required |
| `oliviadb.api.key` | an API key whose profile may insert, update and delete the nodes written | none |
| `oliviadb.ca.file` | PEM file of the server certificate to trust (note: the server image's self-signed certificate names only `localhost` unless `OLIVIADB_TLS_NAME=oliviadb` is set on the server container to match `https://oliviadb:8443`) | the JVM's trust store |
| `oliviadb.path` | path template of the node a record writes; placeholders `{key}`, `{key.a.b}`, `{value.a.b}`, `{topic}`, each percent-encoded as one key part (`/`, `~` and spaces are encoded) | required unless every topic has its own |
| `oliviadb.topic.<topic>.path` | the template of one topic | none |
| `oliviadb.fields` | `target=source` pairs (`value.a.b` or `key.a.b`); a bare name means `value.<name>`; a source that is absent or null writes null, which the server accepts for an optional field and refuses otherwise | empty: every top-level field of the value under its own name |
| `oliviadb.fields.exclude` | top-level fields not copied when there is no mapping | empty |
| `oliviadb.delete.on.null` | a record with a null value deletes the node and everything below it | `true` |
| `oliviadb.delete.field`, `oliviadb.delete.value` | a value field (`a.b`) whose text equals the value marks a delete record, e.g. `op` and `d` (Debezium), `__deleted` and `true` | none |
| `oliviadb.max.retries`, `oliviadb.retry.backoff.ms` | retries of a write that failed with a retryable error (503, 429, a connection error); then the task throws `RetriableException` and the worker delivers the batch again | 5, 500 |

The source, `com.oliviadb.kafka.connect.OliviaDbSourceConnector`:

| Key | Meaning | Default |
|---|---|---|
| `oliviadb.url`, `oliviadb.api.key`, `oliviadb.ca.file` | as for the sink (set `OLIVIADB_TLS_NAME=oliviadb` on the server container when connecting as `https://oliviadb:8443` with the image's self-signed certificate); the key's profile needs a `watch` grant on every path | required (url) |
| `oliviadb.source.paths` | paths of the stream: a prefix, or `*` in a key position (`Customer/*`, `Account/*/Entry`) | required |
| `oliviadb.source.topic` | topic template; `{aggregate}` is the first path segment, `{op}` the operation | `{aggregate}` |
| `oliviadb.source.from` | where a connector with no stored position starts: `now` or `start` (every change the server still keeps) | `now` |
| `oliviadb.source.batch.size`, `oliviadb.source.poll.ms` | most records per poll, wait for the first change | 500, 500 |
| `oliviadb.source.reconnect.backoff.ms` | pause before the stream is opened again | 1000 |

Connect's own settings (`topics`, converters, `errors.*`, `tasks.max`) work as for any connector; the source
runs one task, because the stream has one position.

## Errors

| You see | What happened | What to do |
| --- | --- | --- |
| 400 from `POST /connectors`, naming a setting | A setting is missing or wrong | Correct it; `PUT /connector-plugins/<class>/config/validate` checks without creating |
| `Could not initialize dead letter queue` | The dead-letter topic asks for three replicas on a smaller cluster | Set `errors.deadletterqueue.topic.replication.factor` |
| A task failed, with topic, partition and offset | The mapping or the server refused a record (missing placeholder, 422, 409, no parent) | Correct the record or the mapping, or send refused records to a dead-letter queue |
| `RetriableException` | 503, 429 or no connection after the retries | Nothing: the worker delivers the batch again |
| The source task failed with 401, 403 or 410 | The key, the `watch` grant, or a position older than the history kept | Correct the key or profile; after 410 start again with `oliviadb.source.from` |

## Limits

* One record is one request of one node: no transaction over several records.
* A node written is replaced whole: fields the record does not set are not kept.
* Delivery is at least once, and the sink sends no idempotency key: each repeat writes a new version.
* The converters tested are Kafka's JSON and string converters.

## Supported versions

| | Version |
| --- | --- |
| Kafka Connect | built against the API of 3.9.0; tested on `apache/kafka:3.9.1` |
| Java | 17 or later |
| `oliviadb-kafka-connect` | on Maven Central from 0.6.0 |

## Where the switches are

* **Connector configuration.** Nothing is switched on in the server for the connectors: the sink uses the
  aggregate API and the source the change stream.
* **Access.** The profile of the key: `insert`, `update` and `delete` for what the sink writes, `watch` for
  what the source reads.
* **Deletes.** `oliviadb.delete.on.null` (on by default), or a marker with `oliviadb.delete.field` and
  `oliviadb.delete.value`.
* **A refused record** fails the task, unless `errors.tolerance=all` names a dead-letter queue.
