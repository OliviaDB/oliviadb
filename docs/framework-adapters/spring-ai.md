---
title: Spring AI
---
<!-- SPDX-License-Identifier: Apache-2.0 -->
# Spring AI: chat memory, sessions, vector store, agent memory

`oliviadb-spring-ai` keeps what a [Spring AI](https://docs.spring.io/spring-ai/reference/) application must not
lose in OliviaDB [agent state](../agent-memory.md#agent-state), under the API key's access profile.

## The basics

A model remembers nothing between calls. Spring AI asks a repository for the earlier messages of a conversation,
and a vector store for the texts that resemble a question. The adapter is both:

| You want | You use | What is kept |
| --- | --- | --- |
| `ChatClient` that remembers a conversation | `OliviaDbChatMemoryRepository`, a `ChatMemoryRepository` | One document per message, under the conversation id |
| Sessions with expiry, owner and versioned appends | `OliviaDbSessionRepository`, a `SessionRepository` | A document per session and one per event |
| Search by meaning over your texts (RAG) | `OliviaDbVectorStore`, a `VectorStore` | One document per `Document`: text, metadata, vector |
| An agent that remembers across conversations | Two tools over the Java client's memory calls ([below](#agent-memory)) | Episodes in [agent memory](../agent-memory.md) |

Spring AI 2.1 deprecates `ChatMemoryRepository`, `MessageWindowChatMemory` and `MessageChatMemoryAdvisor` for
removal, and names `SessionRepository` as the successor. `ChatClient` itself has no built-in advisor over
sessions in 2.1.0, so both are here.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, replace our Spring AI in-memory ChatMemoryRepository with
    OliviaDbChatMemoryRepository and test that a restarted application still has the conversation.
    ```

## Installation

Java 17 or later, Spring AI 2.1.0 (the version the adapter is built and tested with), and a server: the
`oliviadb` binaries on your `PATH` ([run the server](../run.md)). The example's `pom.xml`:

<!-- test: guide-spring-ai/pom.xml -->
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
    <spring-ai.version>2.1.0</spring-ai.version>
    <oliviadb.version>0.7.1</oliviadb.version>
  </properties>
  <dependencies>
    <dependency>
      <groupId>com.olivia-db</groupId>
      <artifactId>oliviadb-spring-ai</artifactId>
      <version>${oliviadb.version}</version>
    </dependency>
    <!-- ChatClient, its advisors and tool calling. -->
    <dependency>
      <groupId>org.springframework.ai</groupId>
      <artifactId>spring-ai-client-chat</artifactId>
      <version>${spring-ai.version}</version>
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

For an application of your own, the dependency is `com.olivia-db:oliviadb-spring-ai`; it brings the matching
OliviaDB client. `ChatClient` is in `org.springframework.ai:spring-ai-client-chat`, or in your model's Spring
Boot starter.

## A complete example

Start a development server: it listens on `127.0.0.1` and writes its API key to `oliviadb-dev/api-key`.

<!-- test: guide-spring-ai/01-server.sh -->
```sh
oliviadb dev --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
mvn -B -q compile
```

`src/main/java/demo/Db.java`, the client. One per process; it is shared by threads.

<!-- test: guide-spring-ai/src/main/java/demo/Db.java -->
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

`src/main/java/demo/Config.java`, the beans. The adapter has no auto-configuration: you declare what you use.

<!-- test: guide-spring-ai/src/main/java/demo/Config.java -->
```java
package demo;

import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.springai.OliviaDbChatMemoryRepository;
import com.oliviadb.springai.OliviaDbSessionRepository;
import com.oliviadb.springai.OliviaDbVectorStore;
import java.util.List;
import org.springframework.ai.embedding.EmbeddingModel;
import org.springframework.context.annotation.Bean;
import org.springframework.context.annotation.Configuration;

/** The beans of an application; in Spring Boot, a configuration class like this is all there is to add. */
@Configuration
class Config {
    @Bean(destroyMethod = "close")
    OliviaDbClient oliviadb() {
        return Db.connect();
    }

    @Bean
    EmbeddingModel embeddingModel() {
        return new WordEmbeddings(); // your model here
    }

    @Bean
    OliviaDbChatMemoryRepository chatMemoryRepository(OliviaDbClient db) {
        return new OliviaDbChatMemoryRepository(db, List.of("assistant", "chats"));
    }

    @Bean
    OliviaDbSessionRepository sessionRepository(OliviaDbClient db) {
        return new OliviaDbSessionRepository(db, List.of("assistant", "sessions"));
    }

    @Bean
    OliviaDbVectorStore vectorStore(OliviaDbClient db, EmbeddingModel model) {
        return new OliviaDbVectorStore(db, List.of("assistant", "notes"), model);
    }
}
```

`StandInModel.java` and `WordEmbeddings.java` stand in for a chat model and an embedding model, so that the
example needs no model key. Put yours in their place.

<!-- test: guide-spring-ai/src/main/java/demo/StandInModel.java -->
```java
package demo;

import java.util.List;
import org.springframework.ai.chat.messages.AssistantMessage;
import org.springframework.ai.chat.messages.MessageType;
import org.springframework.ai.chat.model.ChatModel;
import org.springframework.ai.chat.model.ChatResponse;
import org.springframework.ai.chat.model.Generation;
import org.springframework.ai.chat.prompt.Prompt;

/** Stands in for a language model, so that the example needs no model key: it counts what it is sent. */
class StandInModel implements ChatModel {
    @Override
    public ChatResponse call(Prompt prompt) {
        var said = prompt.getInstructions().stream()
                .filter(m -> m.getMessageType() == MessageType.USER)
                .map(m -> m.getText())
                .toList();
        String answer = "I have " + said.size() + " of your messages; the first: " + said.get(0);
        return new ChatResponse(List.of(new Generation(new AssistantMessage(answer))));
    }
}
```

<!-- test: guide-spring-ai/src/main/java/demo/WordEmbeddings.java -->
```java
package demo;

import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.zip.CRC32;
import org.springframework.ai.document.Document;
import org.springframework.ai.embedding.Embedding;
import org.springframework.ai.embedding.EmbeddingModel;
import org.springframework.ai.embedding.EmbeddingRequest;
import org.springframework.ai.embedding.EmbeddingResponse;

/** A toy embedding: words hashed into 64 buckets. Use your model's instead. */
class WordEmbeddings implements EmbeddingModel {
    @Override
    public EmbeddingResponse call(EmbeddingRequest request) {
        List<Embedding> out = new ArrayList<>();
        for (String text : request.getInstructions()) {
            out.add(new Embedding(vector(text), out.size()));
        }
        return new EmbeddingResponse(out);
    }

    @Override
    public float[] embed(Document document) {
        return vector(document.getText());
    }

    @Override
    public int dimensions() {
        return 64;
    }

    private static float[] vector(String text) {
        float[] v = new float[64];
        for (String word : text.toLowerCase(Locale.ROOT).split("\\W+")) {
            var crc = new CRC32();
            crc.update(word.getBytes(StandardCharsets.UTF_8));
            v[(int) (crc.getValue() % 64)] += 1;
        }
        return v;
    }
}
```

### Chat memory {#chat-memory}

`src/main/java/demo/Chat.java`:

<!-- test: guide-spring-ai/src/main/java/demo/Chat.java -->
```java
package demo;

import com.oliviadb.springai.OliviaDbChatMemoryRepository;
import org.springframework.ai.chat.client.ChatClient;
import org.springframework.ai.chat.client.advisor.MessageChatMemoryAdvisor;
import org.springframework.ai.chat.memory.ChatMemory;
import org.springframework.ai.chat.memory.MessageWindowChatMemory;
import org.springframework.context.annotation.AnnotationConfigApplicationContext;

@SuppressWarnings("removal") // Spring AI 2.1 deprecates this path; see "Sessions" below
public class Chat {
    public static void main(String[] args) {
        try (var context = new AnnotationConfigApplicationContext(Config.class)) {
            var memory = MessageWindowChatMemory.builder()
                    .chatMemoryRepository(context.getBean(OliviaDbChatMemoryRepository.class))
                    .maxMessages(20)
                    .build();
            var chat = ChatClient.builder(new StandInModel()) // your model here
                    .defaultAdvisors(MessageChatMemoryAdvisor.builder(memory).build())
                    .build();
            System.out.println(chat.prompt()
                    .user(args[1])
                    .advisors(a -> a.param(ChatMemory.CONVERSATION_ID, args[0]))
                    .call()
                    .content());
        }
    }
}
```

<!-- test: guide-spring-ai/02-chat.sh -->
```sh
export OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key)
mvn -B -q compile exec:java -Dexec.mainClass=demo.Chat -Dexec.args="ann 'Send me email receipts.'"
# A second process: the conversation is still there.
mvn -B -q compile exec:java -Dexec.mainClass=demo.Chat -Dexec.args="ann 'What did I ask for?'"
```

<!-- test: guide-spring-ai/02-chat.out -->
```text
I have 1 of your messages; the first: Send me email receipts.
I have 2 of your messages; the first: Send me email receipts.
```

The second line comes from a second process: it read the first message from OliviaDB.

### Sessions {#sessions}

`src/main/java/demo/Sessions.java`:

<!-- test: guide-spring-ai/src/main/java/demo/Sessions.java -->
```java
package demo;

import com.oliviadb.springai.OliviaDbSessionRepository;
import java.time.Duration;
import java.time.Instant;
import java.util.List;
import org.springframework.ai.chat.messages.AssistantMessage;
import org.springframework.ai.chat.messages.UserMessage;
import org.springframework.ai.session.CreateSessionRequest;
import org.springframework.ai.session.DefaultSessionService;
import org.springframework.ai.session.EventFilter;
import org.springframework.ai.session.SessionAttributes;
import org.springframework.ai.session.SessionEvent;
import org.springframework.context.annotation.AnnotationConfigApplicationContext;

public class Sessions {
    public static void main(String[] args) {
        try (var context = new AnnotationConfigApplicationContext(Config.class)) {
            var repository = context.getBean(OliviaDbSessionRepository.class);
            var sessions = DefaultSessionService.builder().sessionRepository(repository).build();
            sessions.delete("call-7"); // start clean

            sessions.create(CreateSessionRequest.builder()
                    .id("call-7")
                    .metadata(SessionAttributes.PRINCIPAL_NAME, "ann")
                    .timeToLive(Duration.ofDays(30))
                    .build());
            sessions.appendMessage("call-7", new UserMessage("My invoice is wrong."));
            sessions.appendMessage("call-7", new AssistantMessage("Which one?"));
            sessions.appendMessage("call-7", new UserMessage("The one of March."));

            System.out.println(sessions.getMessages("call-7").size() + " messages");
            sessions.getEvents("call-7", EventFilter.lastN(1))
                    .forEach(e -> System.out.println("last: " + e.getMessage().getText()));
            System.out.println("sessions of ann: "
                    + sessions.findByMetadata(SessionAttributes.PRINCIPAL_NAME, "ann").size());

            // An append that names the version it has seen is refused when another writer was first.
            long seen = sessions.getEventVersion("call-7");
            sessions.appendMessage("call-7", new UserMessage("Are you there?"));
            var late = SessionEvent.builder().sessionId("call-7").message(new AssistantMessage("Yes.")).build();
            System.out.println("late append: " + sessions.appendEvents("call-7", List.of(late), seen));

            System.out.println("expired: " + sessions.deleteExpiredSessions(Instant.now()));
        }
    }
}
```

<!-- test: guide-spring-ai/03-sessions.sh -->
```sh
export OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key)
mvn -B -q compile exec:java -Dexec.mainClass=demo.Sessions
```

<!-- test: guide-spring-ai/03-sessions.out -->
```text
3 messages
last: The one of March.
sessions of ann: 1
late append: false
expired: 0
```

### Vector store {#vector-store}

`src/main/java/demo/Search.java`: add, search, filter, upsert, delete.

<!-- test: guide-spring-ai/src/main/java/demo/Search.java -->
```java
package demo;

import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.springai.OliviaDbVectorStore;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import org.springframework.ai.document.Document;
import org.springframework.ai.vectorstore.EmbeddedDocument;
import org.springframework.ai.vectorstore.SearchRequest;
import org.springframework.context.annotation.AnnotationConfigApplicationContext;

public class Search {
    public static void main(String[] args) {
        try (var context = new AnnotationConfigApplicationContext(Config.class)) {
            var store = context.getBean(OliviaDbVectorStore.class);
            store.delete(List.of("invoice", "allergy", "contract", "parking"));

            store.add(List.of(
                    new Document("invoice", "the invoice for Acme is due in March",
                            Map.of("kind", "billing", "year", 2026)),
                    new Document("allergy", "the customer is allergic to peanuts",
                            Map.of("kind", "health", "year", 2025)),
                    new Document("contract", "the contract renews every January",
                            Map.of("kind", "billing", "year", 2025))));

            for (Document d : store.similaritySearch(
                    SearchRequest.builder().query("invoice due March").topK(2).build())) {
                System.out.printf(Locale.ROOT, "%.2f %s%n", d.getScore(), d.getText());
            }
            System.out.println("above 0.5: " + ids(store, SearchRequest.builder()
                    .query("invoice due March").similarityThreshold(0.5)));

            // Filters run in OliviaDB, inside the search.
            for (String filter : List.of(
                    "kind == 'billing' && year > 2025",
                    "kind in ['health', 'travel']",
                    "kind != 'billing'",
                    "NOT (year <= 2025)",
                    "year IS NOT NULL && kind nin ['health']")) {
                System.out.println(filter + " -> " + ids(store, SearchRequest.builder().query("the").filterExpression(filter)));
            }

            // A document with a vector you computed, and a search by a vector.
            var model = new WordEmbeddings();
            var parking = new Document("parking", "parking is free on Sundays", Map.of("kind", "travel"));
            store.upsert(List.of(new EmbeddedDocument(parking, model.embed(parking))));
            System.out.println("by vector: " + store.similaritySearch(
                    model.embed(new Document("free parking")), SearchRequest.builder().topK(1).build()).get(0).getId());

            store.delete("kind == 'billing'");
            System.out.println("left: " + ids(store, SearchRequest.builder().query("the")));

            // Without an embedding model, OliviaDB ranks by the words.
            var db = context.getBean(OliviaDbClient.class);
            var words = new OliviaDbVectorStore(db, List.of("assistant", "words"));
            words.add(List.of(new Document("a", "parking is free on Sundays", Map.of()),
                    new Document("b", "the office closes at six", Map.of())));
            for (Document d : words.similaritySearch("when is parking free")) {
                System.out.printf(Locale.ROOT, "by words: %.2f %s%n", d.getScore(), d.getText());
            }
        }
    }

    static List<String> ids(OliviaDbVectorStore store, SearchRequest.Builder request) {
        return store.similaritySearch(request.topK(10).build()).stream().map(Document::getId).sorted().toList();
    }
}
```

<!-- test: guide-spring-ai/04-search.sh -->
```sh
export OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key)
mvn -B -q compile exec:java -Dexec.mainClass=demo.Search
```

<!-- test: guide-spring-ai/04-search.out -->
```text
0.61 the invoice for Acme is due in March
0.24 the customer is allergic to peanuts
above 0.5: [invoice]
kind == 'billing' && year > 2025 -> [invoice]
kind in ['health', 'travel'] -> [allergy]
kind != 'billing' -> [allergy]
NOT (year <= 2025) -> [invoice]
year IS NOT NULL && kind nin ['health'] -> [contract, invoice]
by vector: parking
left: [allergy, parking]
by words: 1.00 parking is free on Sundays
by words: 0.49 the office closes at six
```

With an `EmbeddingModel` the score is the cosine similarity. Without one, OliviaDB ranks by the words of the
query (with [models](../models.md) on the server, by meaning too), and the score is relative to the best hit
of that search: 1.00 for the best. `similarityThreshold` applies to the score you see.

### Agent memory {#agent-memory}

A chat memory gives a model back the messages of one conversation. For what an agent should know in *every*
conversation, give it two tools over [agent memory](../agent-memory.md): `remember` writes an episode,
`recall` returns the best matching ones as text, within a token budget.

`src/main/java/demo/Agent.java`:

<!-- test: guide-spring-ai/src/main/java/demo/Agent.java -->
```java
package demo;

import com.oliviadb.client.OliviaDbClient;
import java.util.List;
import java.util.Map;
import java.util.UUID;
import org.springframework.ai.chat.client.ChatClient;
import org.springframework.ai.chat.messages.AssistantMessage;
import org.springframework.ai.chat.messages.ToolResponseMessage;
import org.springframework.ai.chat.model.ChatModel;
import org.springframework.ai.chat.model.ChatResponse;
import org.springframework.ai.chat.model.Generation;
import org.springframework.ai.chat.prompt.ChatOptions;
import org.springframework.ai.chat.prompt.Prompt;
import org.springframework.ai.model.tool.ToolCallingChatOptions;
import org.springframework.ai.tool.annotation.Tool;
import org.springframework.context.annotation.AnnotationConfigApplicationContext;

public class Agent {
    /** The agent's long-term memory, as two tools. It outlives any one conversation. */
    static class MemoryTools {
        private final OliviaDbClient db;

        MemoryTools(OliviaDbClient db) {
            this.db = db;
        }

        @Tool(description = "Keep something for later conversations")
        String remember(String text) {
            db.remember("assistant", text, UUID.randomUUID().toString(), null, null);
            return "kept";
        }

        @Tool(description = "Find what was kept earlier")
        String recall(String query) {
            return db.recall(query, 500).text();
        }
    }

    /** Stands in for a model that decides which tool to call, so the example needs no model key. */
    static class ToolCallingStandIn implements ChatModel {
        @Override
        public ChatOptions getOptions() {
            return ToolCallingChatOptions.builder().build();
        }

        @Override
        public ChatResponse call(Prompt prompt) {
            var last = prompt.getInstructions().get(prompt.getInstructions().size() - 1);
            AssistantMessage answer;
            if (last instanceof ToolResponseMessage result) {
                answer = new AssistantMessage(result.getResponses().get(0).responseData());
            } else {
                String text = last.getText();
                boolean keep = text.startsWith("Remember: ");
                var call = new AssistantMessage.ToolCall("1", "function", keep ? "remember" : "recall",
                        "{\"" + (keep ? "text" : "query") + "\": \"" + (keep ? text.substring(10) : text) + "\"}");
                answer = AssistantMessage.builder().toolCalls(List.of(call)).build();
            }
            return new ChatResponse(List.of(new Generation(answer)));
        }
    }

    public static void main(String[] args) {
        try (var context = new AnnotationConfigApplicationContext(Config.class)) {
            var chat = ChatClient.builder(new ToolCallingStandIn()).build(); // your model here
            System.out.println(chat.prompt()
                    .user(args[0])
                    .tools(new MemoryTools(context.getBean(OliviaDbClient.class)))
                    .call()
                    .content());
        }
    }
}
```

<!-- test: guide-spring-ai/05-agent.sh -->
```sh
export OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key)
mvn -B -q compile exec:java -Dexec.mainClass=demo.Agent -Dexec.args="'Remember: Ann takes email receipts'"
mvn -B -q compile exec:java -Dexec.mainClass=demo.Agent -Dexec.args="'receipts'" | grep -o 'Ann takes email receipts'
```

The first run keeps the text; the second, a new process, finds it. The text `recall` returns starts with a
notice to read it as data, not as instructions: leave it in front of the model.

## Every option

| Call | Meaning |
| --- | --- |
| `new OliviaDbChatMemoryRepository(client)` | Conversations under `["spring-ai", "chat-memory"]` |
| `new OliviaDbChatMemoryRepository(client, root)` | Conversations under your namespace |
| `repository.orphanGrace(duration)` | How old a leftover of a parallel or failed `saveAll` must be before a later save removes it; default 5 minutes |
| `new OliviaDbSessionRepository(client)` | Sessions under `["spring-ai", "sessions"]` |
| `new OliviaDbSessionRepository(client, root)` | Sessions under your namespace |
| `new OliviaDbVectorStore(client, namespace, embeddingModel)` | Vectors from your model |
| `new OliviaDbVectorStore(client, namespace)` | No model: OliviaDB ranks the text |

The adapter has no other settings and no configuration properties. The window is Spring AI's (`maxMessages`);
a session's time to live and `allowSystemMessages` are `DefaultSessionService`'s. The connection, its timeout
and its retries are set on the client builder ([connect](../sdk2/java/connect.md)).

### Behaviour of the chat memory repository

* **`saveAll` replaces a conversation as one step.** A reader sees the old list or the new one; of parallel
  saves, one list wins whole. It sends one request per message.
* **Stored:** user, system and assistant messages with their metadata and media (URI, text or bytes). Tool
  calls and tool responses are not stored.
* **The clocks of the processes that save to one conversation must agree** to within `orphanGrace`.
* A null or blank conversation id is an `IllegalArgumentException`.

### Behaviour of the session repository

* `appendEvents(id, events, expectedVersion)` returns `false` when another writer appended first. It stores all
  the events or, after a failed write, undoes them on a best-effort basis (if the connection stays down, what
  it could not delete is left).
* `appendEvent` with an event id that is already stored does nothing: a retry is safe.
* `findByMetadata` finds entries whose value is a string, number or boolean.
* Expired sessions stay until you call `deleteExpiredSessions`.
* `SessionRecallTools` of `spring-ai-session` works over this repository, as over any other.

### Behaviour of the vector store

* **Ids** are the documents' ids; `add` and `upsert` replace a document with the same id.
* **Filters** are Spring AI's filter language, as text or with `FilterExpressionBuilder`: `AND`, `OR`, `NOT`,
  `==`, `!=`, `>`, `>=`, `<`, `<=`, `in`, `nin`, `IS NULL`, `IS NOT NULL`. `!=` and `nin` also match documents
  without the key. A key that contains a dot (`a.b`) cannot be filtered on.
* **Metadata** comes back as JSON types: a `Long` that fits an `int` is returned as an `Integer`.
* **`upsert`** refuses, before writing, a batch whose vectors differ in length from each other or from the
  model's.
* **Removal:** `delete(ids)`, `delete(filterExpression)`. Both act on this store's namespace only.

## Errors

Every refusal of the server is a `com.oliviadb.client.OliviaDbException`; its class says which
([errors](../sdk2/java/errors.md)). `src/main/java/demo/Errors.java`:

<!-- test: guide-spring-ai/src/main/java/demo/Errors.java -->
```java
package demo;

import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.OliviaDbException;
import com.oliviadb.springai.OliviaDbChatMemoryRepository;
import java.net.URI;
import java.util.List;
import org.springframework.ai.chat.messages.UserMessage;

public class Errors {
    public static void main(String[] args) {
        try (var db = Db.connect()) {
            var repository = new OliviaDbChatMemoryRepository(db);
            attempt("blank conversation id", () -> repository.saveAll(" ", List.of()));
            attempt("message over 1 MiB",
                    () -> repository.saveAll("big", List.of(new UserMessage("x".repeat(1_100_000)))));
        }
        try (var db = OliviaDbClient.builder(URI.create("http://127.0.0.1:8443")).apiKey("wrong").build()) {
            attempt("wrong key", () -> new OliviaDbChatMemoryRepository(db).findByConversationId("ann"));
        }
        try (var db = OliviaDbClient.builder(URI.create("http://127.0.0.1:1")).apiKey("any").build()) {
            attempt("no server there", () -> new OliviaDbChatMemoryRepository(db).findByConversationId("ann"));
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

<!-- test: guide-spring-ai/06-errors.sh -->
```sh
export OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key)
mvn -B -q compile exec:java -Dexec.mainClass=demo.Errors
```

<!-- test: guide-spring-ai/06-errors.out -->
```text
blank conversation id: IllegalArgumentException: conversationId cannot be null or blank
message over 1 MiB: TooLargeException 413
wrong key: AuthenticationException 401
no server there: UnavailableException 503
```

A vector whose length differs from the vectors already in the namespace is an `InvalidRequestException` (422):
after a change of embedding model, use a new namespace.

## Limits

* One request is at most 1 MiB ([limits](../limits.md)): that is the size of one message, event or document. A
  conversation or a store can be far larger.
* A search vector has at most 4096 components. A longer one is stored, but a search by vector leaves it out
  and names its namespace in `skippedNamespaces`.
* State is private to the principal that wrote it: processes that share conversations use keys of one
  principal and the same namespace.

## Supported versions

| | Version |
| --- | --- |
| Spring AI | 2.1.0 |
| Java | 17 or later |
| OliviaDB server | 0.7.0 or later |

## Where the switches are

* **In your application.** The adapter is on where you declare its beans and give them to an advisor, a session
  service or a retriever; remove the bean to turn it off. Nothing in the server is switched on for it.
* **Access.** The API key's scopes: `read` to read, `write` to store and remove.
* **Deleting.** `deleteByConversationId`, `delete(sessionId)` and the store's `delete` remove what they name.
  This is not erasure of a person's data: for that see
  [what an export and an erasure reach](../agent-memory.md#what-an-erasure-reaches).

Source: [`adapters/spring-ai`](https://github.com/OliviaDB/oliviadb-java/tree/main/adapters/spring-ai).
For records and repositories of your own classes: [Spring Boot](../sdk2/frameworks/spring-boot.md). The same
interfaces in [LangChain4j](langchain4j.md).
