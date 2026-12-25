<!-- SPDX-License-Identifier: Apache-2.0 -->
# Kafka

OliviaDB works with Kafka in both directions. **Into OliviaDB**, the Kafka Connect sink connector
`oliviadb-kafka-connect` (repository `oliviadb-java`, Apache-2.0) writes the records of topics into
aggregates. **Out of OliviaDB**, the same module's source connector (`OliviaDbSourceConnector`)
publishes the [change stream](network-api.md#change-stream-cdc) on topics: one record per change,
the node's path as the key, the change as the value, the stream `position` as the Connect offset.
Delivery is at least once and resumes after the last committed position, also when the stream
drops; the `key` in each change is the same on every copy, so a consumer drops a repeat. Configuration
keys are in the module's README (`oliviadb.source.paths`, `oliviadb.source.topic`,
`oliviadb.source.from`). The key's access profile needs a `watch` grant on every path. Tested against a real Apache Kafka 3.9.1 broker and a real server, both connectors also on a Connect
worker in distributed mode (restarted in between), with Kafka's own converters.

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
  <version>0.7.0</version>
</dependency>
```

A Connect worker loads a connector from a directory of its `plugin.path` that holds the connector
jar and the jars it needs. That directory is the **plugin archive**
`oliviadb-kafka-connect-<version>-plugin.zip`, attached to each release of the
[`oliviadb-java` repository](https://github.com/OliviaDB/oliviadb-java/releases) after 0.6.0
(it holds the connector, `oliviadb-client` and Jackson; the Connect API and the Kafka client are the
worker's own). For 0.6.0, which has no archive, build it from the tag `v0.6.0` of that repository:

```sh
git clone --branch v0.6.0 https://github.com/OliviaDB/oliviadb-java.git
cd oliviadb-java/oliviadb-kafka-connect
mvn -B package -DskipTests
```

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
The converters tested are Kafka's own (JSON and string). Delivery is at least once.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, set up the OliviaDB Kafka Connect sink for our "orders" topic:
    a profile for the connector that may insert, update and delete Customer/{id}/Order, a connector
    configuration that builds the path from the record's key (customer and number, so the tombstone can delete) and maps its amount and date to
    fields, and a script that produces five records (one update, one tombstone), redelivers the batch
    and shows the nodes are unchanged by the redelivery. Run it against a local Kafka and server.
    ```
