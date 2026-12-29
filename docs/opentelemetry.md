---
title: OpenTelemetry
---
<!-- SPDX-License-Identifier: Apache-2.0 -->
# OpenTelemetry: one trace from your service into the database

OliviaDB exports its traces and metrics over OTLP, and reads the `traceparent` header of a request, so
the server's spans are part of your service's trace.

## The basics

| What | Where it is | What you get |
| --- | --- | --- |
| Server export | `oliviadb-server`, switched on by `OLIVIADB_OTLP` | A span for each request and the server's metrics, sent to your collector |
| Trace context | A `traceparent` header (or the native protocol's parameter) | The server's span is a child of yours |
| Java client spans | `com.olivia-db:oliviadb-otel`, on a `Db` (`Db.instrument`) | A client span for each request of that `Db`, and the header set from the current span |

**Which Java API for client spans:** `Db` and the generated `<Schema>Db` classes. [Your own
classes](sdk2/index.md) (`EntityDb`) and code of `codegen --api 2` (`V2Db`) send the `traceparent` of
the client, so the server's spans are children of your current span, without a client span of their own.

Python, JavaScript and Rust clients take a `traceparent` source of their own (see each language's
connect page) and have a request hook on the client (`on_request`, `onRequest`) that every API goes
through: make your spans or metrics there. Everything about the server's spans, attributes and metrics is in
[observability](observability.md).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, export OliviaDB's traces to our collector, and add oliviadb-otel to
    the Java service so that a database request appears under the service's span. Send one request and
    show that the server's span has the client span as its parent, with no key or value in any attribute.
    ```

## Installation

Java 17 or later for the client module; the server needs nothing extra. The example runs an
[OpenTelemetry Collector](https://opentelemetry.io/docs/collector/) in Docker that prints what it receives,
and a Java program. Its `pom.xml`:

<!-- test: guide-opentelemetry/pom.xml -->
```xml
<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>traced</artifactId>
  <version>1.0</version>
  <properties>
    <maven.compiler.release>17</maven.compiler.release>
    <project.build.sourceEncoding>UTF-8</project.build.sourceEncoding>
    <oliviadb.version>0.7.1</oliviadb.version>
    <opentelemetry.version>1.68.0</opentelemetry.version>
  </properties>
  <dependencies>
    <dependency>
      <groupId>com.olivia-db</groupId>
      <artifactId>oliviadb-otel</artifactId>
      <version>${oliviadb.version}</version>
    </dependency>
    <dependency>
      <groupId>io.opentelemetry</groupId>
      <artifactId>opentelemetry-sdk</artifactId>
      <version>${opentelemetry.version}</version>
    </dependency>
  </dependencies>
  <build>
    <plugins>
      <plugin>
        <groupId>org.codehaus.mojo</groupId>
        <artifactId>exec-maven-plugin</artifactId>
        <version>3.6.3</version>
      </plugin>
    </plugins>
  </build>
</project>
```

## A complete example

`shop.olv`:

<!-- test: guide-opentelemetry/shop.olv -->
```text
schema shop version 1

aggregate Customer {
  key id: string(12)
  1 name: string(80)
}
```

`collector.yaml`, a collector that receives OTLP over HTTP and prints each span:

<!-- test: guide-opentelemetry/collector.yaml -->
```yaml
receivers:
  otlp:
    protocols:
      http:
        endpoint: 0.0.0.0:4318
exporters:
  debug:
    verbosity: detailed
service:
  pipelines:
    traces:
      receivers: [otlp]
      exporters: [debug]
    metrics:
      receivers: [otlp]
      exporters: [debug]
```

`src/main/java/demo/Traced.java`. A real service already has an `OpenTelemetry` instance and an exporter;
here the client's spans are printed:

<!-- test: guide-opentelemetry/src/main/java/demo/Traced.java -->
```java
package demo;

import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.dsl.Db;
import com.oliviadb.client.dsl.Path;
import com.oliviadb.otel.OtelRequestInstrumentation;
import com.oliviadb.otel.OtelTraceparent;
import io.opentelemetry.api.trace.Span;
import io.opentelemetry.sdk.OpenTelemetrySdk;
import io.opentelemetry.sdk.common.CompletableResultCode;
import io.opentelemetry.sdk.trace.SdkTracerProvider;
import io.opentelemetry.sdk.trace.data.SpanData;
import io.opentelemetry.sdk.trace.export.SimpleSpanProcessor;
import io.opentelemetry.sdk.trace.export.SpanExporter;
import java.net.URI;
import java.nio.file.Files;
import java.util.Collection;
import java.util.Map;

public class Traced {
    static final class Print implements SpanExporter {
        @Override
        public CompletableResultCode export(Collection<SpanData> spans) {
            for (SpanData s : spans) {
                System.out.println("client span: " + s.getName());
                if (s.getName().startsWith("oliviadb ")) {
                    write(s.getSpanId());
                }
            }
            return CompletableResultCode.ofSuccess();
        }

        private static void write(String id) {
            try {
                Files.writeString(java.nio.file.Path.of("client-span-id"), id);
            } catch (java.io.IOException e) {
                throw new java.io.UncheckedIOException(e);
            }
        }

        @Override
        public CompletableResultCode flush() {
            return CompletableResultCode.ofSuccess();
        }

        @Override
        public CompletableResultCode shutdown() {
            return CompletableResultCode.ofSuccess();
        }
    }

    public static void main(String[] args) throws Exception {
        var provider = SdkTracerProvider.builder()
                .addSpanProcessor(SimpleSpanProcessor.create(new Print()))
                .build();
        try (var otel = OpenTelemetrySdk.builder().setTracerProvider(provider).build();
                var client = OliviaDbClient.builder(URI.create("http://127.0.0.1:8443"))
                        .apiKey(System.getenv("OLIVIADB_API_KEY"))
                        .traceparent(OtelTraceparent.current()) // the server's spans become children
                        .build()) {
            client.request("POST", "/v1/aggregates/Customer/C1", Map.of("fields", Map.of("name", "Ann")));
            var db = new Db(client).instrument(new OtelRequestInstrumentation(otel)); // a span per request

            Span service = otel.getTracer("shop").spanBuilder("show customer").startSpan();
            try (var scope = service.makeCurrent()) {
                db.getUntyped(Path.root("Customer").key("C1")).send();
            } finally {
                service.end();
            }
        }
    }
}
```

Start the collector, and a development server that exports to it:

<!-- test: guide-opentelemetry/01-start.sh -->
```sh
docker run -d --name otel-example -p 127.0.0.1:4318:4318 \
  -v "$PWD/collector.yaml:/etc/otelcol-contrib/config.yaml:ro" otel/opentelemetry-collector-contrib >/dev/null
OLIVIADB_OTLP=http/protobuf OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318 \
  oliviadb dev shop.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

Run the program, then look for the server's span whose parent is the client's:

<!-- test: guide-opentelemetry/02-run.sh -->
```sh
export OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key)
mvn -B -q compile exec:java -Dexec.mainClass=demo.Traced
# The server sends its spans in batches: wait for this one.
until docker logs otel-example 2>&1 | grep -q "Parent ID *: $(cat client-span-id)"; do sleep 1; done
echo "server spans under the client span: $(docker logs otel-example 2>&1 | grep -c "Parent ID *: $(cat client-span-id)")"
```

<!-- test: guide-opentelemetry/02-run.out -->
```text
client span: oliviadb read
client span: show customer
server spans under the client span: 1
```

Stop both:

<!-- test: guide-opentelemetry/03-stop.sh -->
```sh
kill $(cat oliviadb.pid)
docker rm -f otel-example >/dev/null
```

## Every option

The server's settings (`OLIVIADB_OTLP`, `OLIVIADB_TRACE_RATIO`, `OTEL_EXPORTER_OTLP_ENDPOINT`, headers,
metrics on or off) are in [send telemetry to a collector](observability.md#send-telemetry-to-a-collector).

The Java module:

| Call | Meaning |
| --- | --- |
| `db.instrument(new OtelRequestInstrumentation(openTelemetry))` | A client span `oliviadb <operation>` for each request of a typed `Db` |
| `OtelRequestInstrumentation.global()` | The same over `GlobalOpenTelemetry` |
| `OliviaDbClient.builder(url).traceparent(OtelTraceparent.current())` | The current span as the request's `traceparent`; also on `NativeClient` |
| `OtelTraceparent.of(spanContext)` | The header of a span context you hold |

A client span has the attributes `db.system.name`, `db.operation.name` and `oliviadb.outcome`; a key or a
path is never an attribute.

## Errors

| You see | What happened | What to do |
| --- | --- | --- |
| No spans from the server | `OLIVIADB_OTLP` is unset (the `OTEL_*` variables alone do not switch export on), or the ratio is `0` | Set it; check the endpoint and headers |
| Server spans in a trace of their own | The request carried no `traceparent` | Set `.traceparent(..)` on the client, and make the request inside a span |
| Client spans are missing | The `Db` was not instrumented, or the call was made on the plain client | Use the `Db` that `instrument` returns |

## Limits

* Telemetry is best effort: a full queue or a stopped process can lose spans.
* `tracestate` and baggage are not taken into the server's telemetry.
* Client spans of this module are for Java.

## Supported versions

| | Version |
| --- | --- |
| OpenTelemetry API and SDK (Java) | 1.68.0 |
| Collector in the example | `otel/opentelemetry-collector-contrib` 0.167.0 |
| Java | 17 or later |

## Where the switches are

* **Server export** is off until `OLIVIADB_OTLP` is set; `OLIVIADB_TRACE_RATIO` samples.
* **Client spans** exist only for a `Db` you instrument; the header only with `.traceparent(..)`.
* **A valid sampled parent** makes the server sample the request whatever the ratio; ratio `0` ignores it.

Source: [`oliviadb-otel`](https://github.com/OliviaDB/oliviadb-java/tree/main/oliviadb-otel).
