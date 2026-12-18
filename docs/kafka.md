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
`oliviadb.source.from`). The key's access profile needs a `watch` grant on every path. Tested against
a real Apache Kafka broker and a real server; not tested: a Connect worker in distributed mode,
Schema Registry converters, exactly once.

Use the sink when another system is the source of record for some data and OliviaDB holds the
read side or the working copy: orders from an event stream, customers from a Debezium capture of a
relational database, reference data.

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

<!-- the connector's README lists every key -->

```json
{
  "name": "orders-to-oliviadb",
  "config": {
    "connector.class": "com.oliviadb.kafka.connect.OliviaDbSinkConnector",
    "topics": "orders",
    "value.converter": "org.apache.kafka.connect.json.JsonConverter",
    "value.converter.schemas.enable": "false",
    "oliviadb.url": "https://oliviadb:8443",
    "oliviadb.api.key": "${file:/etc/oliviadb/secrets.properties:api-key}",
    "oliviadb.path": "Customer/{value.customer}/Order/{value.no}",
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

What is **not** there: an idempotency key on aggregate writes. The server honours `Idempotency-Key`
on `POST /v1/memory/remember` only, so a write whose answer was lost is repeated rather than
recognised, and each repeat writes a new version of the node (same content; the `as_of` history
grows). Writes of an aggregate by key, with the version check of the typed clients, are the way to
refuse a stale record; the connector does not do it. Exactly once is not offered.

A record the mapping or the server refuses (a missing placeholder, 422, 409) fails the task and names
topic, partition and offset; with `errors.tolerance=all` and a dead-letter queue the record goes
there. A child written before its parent is refused: order the topics, or put parent and child in
one topic and one partition.

## Tested

The connector's tests (`oliviadb-java`, module `oliviadb-kafka-connect`): the mapping, the task
against the documented routes in memory (order, replay, 404 on delete, retry of 503 and 429, a
refused record), and a real Apache Kafka 3.9.1 broker in a container (produce, consume, convert with
Kafka's own converters, write, replay twice) against an in-memory server and against a real
`oliviadb-server`. Not tested: a running Connect worker in distributed mode, Schema Registry
converters (Avro, Protobuf), a Debezium source in front, exactly once.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, set up the OliviaDB Kafka Connect sink for our "orders" topic:
    a profile for the connector that may insert, update and delete Customer/{id}/Order, a connector
    configuration that maps the record's customer and number to the path and its amount and date to
    fields, and a script that produces five records (one update, one tombstone), redelivers the batch
    and shows the nodes are unchanged by the redelivery. Run it against a local Kafka and server.
    ```
