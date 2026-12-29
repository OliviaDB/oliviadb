---
title: LangChain4j
---
<!-- SPDX-License-Identifier: Apache-2.0 -->
# LangChain4j: chat memory, embedding store, agent memory

`oliviadb-langchain4j` keeps what a [LangChain4j](https://docs.langchain4j.dev/) application must not lose in
OliviaDB [agent state](../agent-memory.md#agent-state), under the API key's access profile.

## The basics

A model remembers nothing between calls. LangChain4j asks a store for the earlier messages of a chat and for the
texts that resemble a question. The adapter is that store:

| You want | You use | What is kept |
| --- | --- | --- |
| A conversation that survives a restart, shared by all instances | `OliviaDbChatMemoryStore`, a `ChatMemoryStore` | One document per message, under the memory id |
| Search by meaning over your texts (RAG) | `OliviaDbEmbeddingStore`, an `EmbeddingStore<TextSegment>` | One document per embedding: vector, text, metadata |
| An agent that remembers across conversations | Two tools over the Java client's memory calls ([below](#agent-memory)) | Episodes in [agent memory](../agent-memory.md) |

The first two are the adapter. The third needs only the Java client, which the adapter brings with it.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, give our LangChain4j AiService a MessageWindowChatMemory over
    OliviaDbChatMemoryStore in its own namespace, and test that a new store object returns the earlier
    messages for the same memory id.
    ```

## Installation

Java 17 or later, LangChain4j 1.24.1 (the version the adapter is built and tested with), and a server:
the `oliviadb` binaries on your `PATH` ([run the server](../run.md)). The example's `pom.xml`:

<!-- test: guide-langchain4j/pom.xml -->
```xml
<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>assistant</artifactId>
  <version>1.0</version>
  <properties>
    <maven.compiler.release>17</maven.compiler.release>
    <!-- Keeps parameter names, which the model sees as the tools' argument names. -->
    <maven.compiler.parameters>true</maven.compiler.parameters>
    <project.build.sourceEncoding>UTF-8</project.build.sourceEncoding>
    <langchain4j.version>1.24.1</langchain4j.version>
    <oliviadb.version>0.7.1</oliviadb.version>
  </properties>
  <dependencies>
    <dependency>
      <groupId>com.olivia-db</groupId>
      <artifactId>oliviadb-langchain4j</artifactId>
      <version>${oliviadb.version}</version>
    </dependency>
    <dependency>
      <groupId>dev.langchain4j</groupId>
      <artifactId>langchain4j</artifactId>
      <version>${langchain4j.version}</version>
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

For an application of your own, the dependency is `com.olivia-db:oliviadb-langchain4j`; it brings the
matching OliviaDB client. `AiServices` is in `dev.langchain4j:langchain4j`, which you add yourself.

## A complete example

Start a development server: it listens on `127.0.0.1` and writes its API key to `oliviadb-dev/api-key`.

<!-- test: guide-langchain4j/01-server.sh -->
```sh
oliviadb dev --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
mvn -B -q compile
```

`src/main/java/demo/Db.java`, the client. One per process; it is shared by threads.

<!-- test: guide-langchain4j/src/main/java/demo/Db.java -->
```java
package demo;

import com.oliviadb.client.OliviaDbClient;
import java.net.URI;
import java.nio.file.Path;

final class Db {
    static OliviaDbClient connect() {
        var builder = OliviaDbClient.builder(
                        URI.create(System.getenv().getOrDefault("OLIVIADB_URL", "http://127.0.0.1:8443")))
                .apiKey(System.getenv("OLIVIADB_API_KEY"));
        String ca = System.getenv("OLIVIADB_CA_FILE"); // for a private certificate authority
        if (ca != null) {
            builder.caFile(Path.of(ca));
        }
        return builder.build();
    }
}
```

### Chat memory {#chat-memory}

`src/main/java/demo/StandInModel.java` stands in for a language model so that the example needs no model key.
Put your `ChatModel` in its place.

<!-- test: guide-langchain4j/src/main/java/demo/StandInModel.java -->
```java
package demo;

import dev.langchain4j.data.message.AiMessage;
import dev.langchain4j.data.message.UserMessage;
import dev.langchain4j.model.chat.ChatModel;
import dev.langchain4j.model.chat.request.ChatRequest;
import dev.langchain4j.model.chat.response.ChatResponse;

/** Stands in for a language model, so that the example needs no model key: it counts what it is sent. */
class StandInModel implements ChatModel {
    @Override
    public ChatResponse doChat(ChatRequest request) {
        var said = request.messages().stream()
                .filter(m -> m instanceof UserMessage)
                .map(m -> ((UserMessage) m).singleText())
                .toList();
        String answer = "I have " + said.size() + " of your messages; the first: " + said.get(0);
        return ChatResponse.builder().aiMessage(AiMessage.from(answer)).build();
    }
}
```

`src/main/java/demo/Chat.java`, one chat per user:

<!-- test: guide-langchain4j/src/main/java/demo/Chat.java -->
```java
package demo;

import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.langchain4j.OliviaDbChatMemoryStore;
import dev.langchain4j.memory.chat.MessageWindowChatMemory;
import dev.langchain4j.service.AiServices;
import dev.langchain4j.service.MemoryId;
import dev.langchain4j.service.UserMessage;
import java.util.List;

public class Chat {
    interface Assistant {
        String chat(@MemoryId String user, @UserMessage String text);
    }

    static Assistant assistant(OliviaDbClient db) {
        var store = new OliviaDbChatMemoryStore(db, List.of("assistant", "chats"));
        return AiServices.builder(Assistant.class)
                .chatModel(new StandInModel()) // your model here
                .chatMemoryProvider(user -> MessageWindowChatMemory.builder()
                        .id(user)
                        .maxMessages(20)
                        .chatMemoryStore(store)
                        .build())
                .build();
    }

    public static void main(String[] args) {
        try (var db = Db.connect()) {
            String user = args[0];
            System.out.println(assistant(db).chat(user, args[1]));
        }
    }
}
```

<!-- test: guide-langchain4j/02-chat.sh -->
```sh
export OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key)
mvn -B -q compile exec:java -Dexec.mainClass=demo.Chat -Dexec.args="ann 'Send me email receipts.'"
# A second process: the conversation is still there.
mvn -B -q compile exec:java -Dexec.mainClass=demo.Chat -Dexec.args="ann 'What did I ask for?'"
```

<!-- test: guide-langchain4j/02-chat.out -->
```text
I have 1 of your messages; the first: Send me email receipts.
I have 2 of your messages; the first: Send me email receipts.
```

The second line comes from a second process: it read the first message from OliviaDB. The `SLF4J(W)` lines
on standard error only say that the example configures no logger.

### Embedding store {#embedding-store}

`src/main/java/demo/WordEmbeddings.java`, a toy embedding model:

<!-- test: guide-langchain4j/src/main/java/demo/WordEmbeddings.java -->
```java
package demo;

import dev.langchain4j.data.embedding.Embedding;
import dev.langchain4j.data.segment.TextSegment;
import dev.langchain4j.model.embedding.EmbeddingModel;
import dev.langchain4j.model.output.Response;
import java.util.List;
import java.util.Locale;
import java.util.zip.CRC32;

/** A toy embedding: words hashed into 64 buckets. Use your model's instead. */
class WordEmbeddings implements EmbeddingModel {
    @Override
    public Response<List<Embedding>> embedAll(List<TextSegment> segments) {
        return Response.from(segments.stream().map(s -> embedding(s.text())).toList());
    }

    private static Embedding embedding(String text) {
        float[] v = new float[64];
        for (String word : text.toLowerCase(Locale.ROOT).split("\\W+")) {
            var crc = new CRC32();
            crc.update(word.getBytes(java.nio.charset.StandardCharsets.UTF_8));
            v[(int) (crc.getValue() % 64)] += 1;
        }
        return Embedding.from(v);
    }
}
```

`src/main/java/demo/Search.java`: add, search, filter, retrieve, remove.

<!-- test: guide-langchain4j/src/main/java/demo/Search.java -->
```java
package demo;

import static dev.langchain4j.store.embedding.filter.MetadataFilterBuilder.metadataKey;

import com.oliviadb.langchain4j.OliviaDbEmbeddingStore;
import dev.langchain4j.data.document.Metadata;
import dev.langchain4j.data.segment.TextSegment;
import dev.langchain4j.rag.content.retriever.EmbeddingStoreContentRetriever;
import dev.langchain4j.rag.query.Query;
import dev.langchain4j.store.embedding.EmbeddingSearchRequest;
import dev.langchain4j.store.embedding.filter.Filter;
import java.util.List;
import java.util.Locale;

public class Search {
    public static void main(String[] args) {
        try (var db = Db.connect()) {
            var model = new WordEmbeddings();
            var store = new OliviaDbEmbeddingStore(db, List.of("assistant", "notes"));
            store.removeAll(); // start clean

            var notes = List.of(
                    TextSegment.from("the invoice for Acme is due in March",
                            Metadata.from("kind", "billing").put("year", 2026)),
                    TextSegment.from("the customer is allergic to peanuts",
                            Metadata.from("kind", "health").put("year", 2025)),
                    TextSegment.from("the contract renews every January",
                            Metadata.from("kind", "billing").put("year", 2025)));
            store.addAll(model.embedAll(notes).content(), notes);

            var query = model.embed("invoice due March").content();
            for (var m : store.search(EmbeddingSearchRequest.builder().queryEmbedding(query).maxResults(2).build())
                    .matches()) {
                System.out.printf(Locale.ROOT, "%.2f %s%n", m.score(), m.embedded().text());
            }

            // Filters run in OliviaDB, inside the search.
            Filter filter = metadataKey("kind").isEqualTo("billing").and(metadataKey("year").isGreaterThan(2025));
            print(store, model, filter);
            print(store, model, metadataKey("kind").isIn("health", "travel"));
            print(store, model, metadataKey("kind").isNotEqualTo("billing"));
            print(store, model, Filter.not(metadataKey("year").isLessThanOrEqualTo(2025)));
            print(store, model, metadataKey("kind").containsString("ill").and(metadataKey("year").isLessThan(2026)));

            // For retrieval augmented generation: give the retriever to AiServices.
            var retriever = EmbeddingStoreContentRetriever.builder()
                    .embeddingStore(store)
                    .embeddingModel(model)
                    .maxResults(1)
                    .build();
            System.out.println(retriever.retrieve(Query.from("peanuts")).get(0).textSegment().text());

            store.removeAll(metadataKey("kind").isEqualTo("billing"));
            print(store, model, metadataKey("year").isGreaterThanOrEqualTo(2000));
        }
    }

    static void print(OliviaDbEmbeddingStore store, WordEmbeddings model, Filter filter) {
        var request = EmbeddingSearchRequest.builder()
                .queryEmbedding(model.embed("the").content())
                .maxResults(10)
                .filter(filter)
                .build();
        System.out.println(store.search(request).matches().stream()
                .map(m -> m.embedded().metadata().getString("kind") + " " + m.embedded().metadata().getInteger("year"))
                .sorted()
                .toList());
    }
}
```

<!-- test: guide-langchain4j/03-search.sh -->
```sh
export OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key)
mvn -B -q compile exec:java -Dexec.mainClass=demo.Search
```

<!-- test: guide-langchain4j/03-search.out -->
```text
0.81 the invoice for Acme is due in March
0.62 the customer is allergic to peanuts
[billing 2026]
[health 2025]
[health 2025]
[billing 2026]
[billing 2025]
the customer is allergic to peanuts
[health 2025]
```

The score is LangChain4j's relevance score of the cosine similarity, `(cosine + 1) / 2`, from 0 to 1.

### Agent memory {#agent-memory}

A chat store gives a model back the messages of one chat. For what an agent should know in *every*
conversation, give it two tools over [agent memory](../agent-memory.md): `remember` writes an episode,
`recall` returns the best matching ones as text, within a token budget.

`src/main/java/demo/Agent.java`:

<!-- test: guide-langchain4j/src/main/java/demo/Agent.java -->
```java
package demo;

import com.oliviadb.client.OliviaDbClient;
import dev.langchain4j.agent.tool.P;
import dev.langchain4j.agent.tool.Tool;
import dev.langchain4j.agent.tool.ToolExecutionRequest;
import dev.langchain4j.data.message.AiMessage;
import dev.langchain4j.data.message.ToolExecutionResultMessage;
import dev.langchain4j.model.chat.ChatModel;
import dev.langchain4j.model.chat.request.ChatRequest;
import dev.langchain4j.model.chat.response.ChatResponse;
import dev.langchain4j.service.AiServices;
import java.util.List;
import java.util.UUID;

public class Agent {
    /** The agent's long-term memory, as two tools. It outlives any one chat. */
    static class MemoryTools {
        private final OliviaDbClient db;

        MemoryTools(OliviaDbClient db) {
            this.db = db;
        }

        @Tool("Keep something for later conversations")
        String remember(@P("what to keep") String text) {
            db.remember("assistant", text, UUID.randomUUID().toString(), null, null);
            return "kept";
        }

        @Tool("Find what was kept earlier")
        String recall(@P("words to look for") String query) {
            return db.recall(query, 500).text();
        }
    }

    interface Assistant {
        String chat(String text);
    }

    /** Stands in for a model that decides which tool to call, so the example needs no model key. */
    static class ToolCallingStandIn implements ChatModel {
        @Override
        public ChatResponse doChat(ChatRequest request) {
            var last = request.messages().get(request.messages().size() - 1);
            AiMessage answer;
            if (last instanceof ToolExecutionResultMessage result) {
                answer = AiMessage.from(result.text());
            } else {
                String text = ((dev.langchain4j.data.message.UserMessage) last).singleText();
                boolean keep = text.startsWith("Remember: ");
                answer = AiMessage.from(ToolExecutionRequest.builder()
                        .id("1")
                        .name(keep ? "remember" : "recall")
                        .arguments("{\"" + (keep ? "text" : "query") + "\": \"" + (keep ? text.substring(10) : text) + "\"}")
                        .build());
            }
            return ChatResponse.builder().aiMessage(answer).build();
        }
    }

    public static void main(String[] args) {
        try (var db = Db.connect()) {
            Assistant assistant = AiServices.builder(Assistant.class)
                    .chatModel(new ToolCallingStandIn()) // your model here
                    .tools(List.of(new MemoryTools(db)))
                    .build();
            System.out.println(assistant.chat(args[0]));
        }
    }
}
```

<!-- test: guide-langchain4j/04-agent.sh -->
```sh
export OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key)
mvn -B -q compile exec:java -Dexec.mainClass=demo.Agent -Dexec.args="'Remember: Ann takes email receipts'"
mvn -B -q compile exec:java -Dexec.mainClass=demo.Agent -Dexec.args="'receipts'" | grep -o 'Ann takes email receipts'
```

The first run prints `kept`; the second, a new process, finds the episode. `recall` ranks by the words of the
query; with [models](../models.md) configured on the server it also ranks by meaning. The text it returns
starts with a notice to read it as data, not as instructions: leave it in front of the model.

## Every option

| Call | Meaning |
| --- | --- |
| `new OliviaDbChatMemoryStore(client)` | Chats under the namespace `["langchain4j", "chat-memory"]` |
| `new OliviaDbChatMemoryStore(client, namespace)` | Chats under your namespace: one per application |
| `new OliviaDbEmbeddingStore(client, namespace)` | Embeddings under your namespace; one namespace holds vectors of one length |

The adapter has no other settings. The window is LangChain4j's (`maxMessages`, or a token window). The
connection, its timeout and its retries are set on the client builder ([connect](../sdk2/java/connect.md)).
The async methods of `ChatMemoryStore` (`getMessagesAsync`, `updateMessagesAsync`, `deleteMessagesAsync`)
run the same calls on the common pool.

### Behaviour of the chat store

* **The memory id is text.** `42` (an `Integer`) and `"42"` are one chat. A null or blank id is an
  `IllegalArgumentException`.
* **`updateMessages` writes only what changed**, although it receives the whole list: an added message is one
  write; a window that drops its oldest message is one delete and one write. When a `SystemMessage` stays at
  the front of a full window, as `MessageWindowChatMemory` keeps it, each added message rewrites the window.
* **A chat has one writer at a time.** The documents of a chat are not changed in one transaction: a reader
  sees the old list, then the old list with the new messages, then the new list.
* A chat stored by a version before 0.6 (one document) is read, and rewritten at the next update.

### Behaviour of the embedding store

* **Ids.** `add(embedding)` and `add(embedding, segment)` return a new UUID. To choose ids for segments, use
  `addAll(ids, embeddings, segments)`; an existing id is replaced.
* **Metadata** keeps its Java type: `String`, `UUID`, `Integer`, `Long`, `Float`, `Double`.
* **Filters:** `isEqualTo`, `isNotEqualTo`, `isGreaterThan`, `isGreaterThanOrEqualTo`, `isLessThan`,
  `isLessThanOrEqualTo`, `isIn`, `isNotIn`, `containsString`, `and`, `or`, `not`. `isNotEqualTo`, `isNotIn`
  and `not` also match segments without the key. A key that contains a dot (`a.b`) cannot be filtered on.
  Another `Filter` class is an `UnsupportedOperationException`.
* **Search** returns at most `maxResults`; `minScore` then drops the weaker ones.
* **Removal:** `remove(id)`, `removeAll(ids)`, `removeAll(filter)`, `removeAll()`. Each acts on this store's
  namespace only, not on namespaces below it. A null or blank id is an `IllegalArgumentException`.

## Errors

Every refusal of the server is a `com.oliviadb.client.OliviaDbException`; its class says which
([errors](../sdk2/java/errors.md)). `src/main/java/demo/Errors.java`:

<!-- test: guide-langchain4j/src/main/java/demo/Errors.java -->
```java
package demo;

import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.OliviaDbException;
import com.oliviadb.langchain4j.OliviaDbChatMemoryStore;
import dev.langchain4j.data.message.UserMessage;
import java.net.URI;
import java.util.List;

public class Errors {
    public static void main(String[] args) {
        try (var db = Db.connect()) {
            var store = new OliviaDbChatMemoryStore(db);
            attempt("blank memory id", () -> store.getMessages(" "));
            attempt("message over 1 MiB", () -> store.updateMessages("big", List.of(UserMessage.from("x".repeat(1_100_000)))));
        }
        try (var db = OliviaDbClient.builder(URI.create("http://127.0.0.1:8443")).apiKey("wrong").build()) {
            attempt("wrong key", () -> new OliviaDbChatMemoryStore(db).getMessages("ann"));
        }
        try (var db = OliviaDbClient.builder(URI.create("http://127.0.0.1:1")).apiKey("any").build()) {
            attempt("no server there", () -> new OliviaDbChatMemoryStore(db).getMessages("ann"));
        }
    }

    static void attempt(String what, Runnable call) {
        try {
            call.run();
            System.out.println(what + ": no error");
        } catch (OliviaDbException e) {
            System.out.println(what + ": " + e.getClass().getSimpleName() + " " + e.status());
        } catch (IllegalArgumentException e) {
            System.out.println(what + ": IllegalArgumentException: " + e.getMessage());
        }
    }
}
```

<!-- test: guide-langchain4j/05-errors.sh -->
```sh
export OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key)
mvn -B -q compile exec:java -Dexec.mainClass=demo.Errors
```

<!-- test: guide-langchain4j/05-errors.out -->
```text
blank memory id: IllegalArgumentException: memoryId cannot be null or blank
message over 1 MiB: TooLargeException 413
wrong key: AuthenticationException 401
no server there: UnavailableException 503
```

A vector whose length differs
from the vectors already in the namespace is an `InvalidRequestException` (422): after a change of embedding
model, use a new namespace.

## Limits

* One request is at most 1 MiB ([limits](../limits.md)). A message is stored as LangChain4j's JSON inside a
  JSON string, so it is escaped twice: about 1 MiB of plain text fits, about a quarter of that in text that is
  all quotes. A chat of many messages can be far larger than 1 MiB.
* A search vector has at most 4096 components. A longer one is stored, but a search by vector leaves it out
  and names its namespace in `skippedNamespaces`.
* State is private to the principal that wrote it: processes that share chats use keys of one principal and
  the same namespace.

## Supported versions

| | Version |
| --- | --- |
| LangChain4j | 1.24.1 |
| Java | 17 or later |
| OliviaDB server | 0.7.0 or later |

## Where the switches are

* **In your application.** The adapter is on when you give the store to the memory or the retriever; remove it
  from the builder to turn it off. Nothing in the server is switched on for it.
* **Access.** The API key's scopes: `read` to read, `write` to store and remove.
* **Deleting.** `deleteMessages(id)` removes a chat, `removeAll()` a vector store. This is not erasure of a
  person's data: for that see [what an export and an erasure reach](../agent-memory.md#what-an-erasure-reaches).

Source: [`adapters/langchain4j`](https://github.com/OliviaDB/oliviadb-java/tree/main/adapters/langchain4j).
The same interfaces in Spring: [Spring AI](spring-ai.md).
