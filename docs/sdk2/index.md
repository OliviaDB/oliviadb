<!-- SPDX-License-Identifier: Apache-2.0 -->
# Your classes are the model

What it is: the second generation of the client libraries (release 0.7.1). You write ordinary
classes (a Python dataclass, a TypeScript class, a Java class, a Rust struct), say what is the key
and what belongs to what, and read and write objects of those classes. Your classes are not generated
from anything, and your program builds no paths. (In Java each field carries a number in its
annotation, and an annotation processor writes the typed constants such as `Account_`.)

What it is for: the application that owns its data. A bank account and its postings, a customer and
their orders: one object with its children is one [aggregate](../concepts.md), read in one request
and changed all or none.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/model-overview.svg"

<figcaption>Above: the schema comes from the classes. Below: read an object, change it, save it in one request</figcaption>
</figure>

How it works:

1. **Mark your classes.** The schema of the database is written from them, and the SDK checks at
   start-up that the server has the same.
2. **Read** an object by its address (`Account "A-1"`). Nothing is loaded behind your back: children
   are read when you ask for them.
3. **Save** it. The SDK sends what you changed, in one request, on the condition that nobody else
   changed the node since you read it.
4. **Run a transaction** for anything that depends on what it read. When that data changed
   meanwhile, your function runs again.

## By language

| Language | Start here | Then |
|---|---|---|
| Python | [Ten minutes to a first object](python/start.md) | [model](python/model.md), [repositories](python/repositories.md), [transactions](python/transactions.md), [errors](python/errors.md), [testing](python/testing.md), [connect](python/connect.md), [schema changes](python/deploy.md), [changes and memory](python/beyond.md) |
| TypeScript | [Ten minutes to a first object](typescript/start.md) | [model](typescript/model.md), [repositories](typescript/repositories.md), [transactions](typescript/transactions.md), [errors](typescript/errors.md), [testing](typescript/testing.md), [connect](typescript/connect.md), [schema changes](typescript/deploy.md), [changes and memory](typescript/beyond.md) |
| Java | [Ten minutes to a first object](java/start.md) | [model](java/model.md), [repositories](java/repositories.md), [transactions](java/transactions.md), [errors](java/errors.md), [testing](java/testing.md), [connect](java/connect.md), [schema changes](java/deploy.md), [changes and memory](java/beyond.md) |
| Rust | [Ten minutes to a first object](rust/start.md) | [model](rust/model.md), [repositories](rust/repositories.md), [transactions](rust/transactions.md), [errors](rust/errors.md), [testing](rust/testing.md), [connect](rust/connect.md), [schema changes](rust/deploy.md), [changes and memory](rust/beyond.md) |

Another language: [HTTP, the native protocol or SQL](other-languages.md).

## By framework

[Spring Boot](frameworks/spring-boot.md), [Quarkus](frameworks/quarkus.md), [Micronaut](frameworks/micronaut.md), [Kotlin](frameworks/kotlin.md), [plain Java](frameworks/java.md), [axum](frameworks/axum.md), [Actix Web](frameworks/actix.md), [FastAPI](frameworks/fastapi.md), [Django](frameworks/django.md), [Flask](frameworks/flask.md), [Next.js](frameworks/nextjs.md),
[NestJS](frameworks/nestjs.md), [Express](frameworks/express.md), [Fastify](frameworks/fastify.md),
[serverless functions](frameworks/serverless.md).

## The languages side by side

| | Python | TypeScript | Java and Kotlin | Rust |
|---|---|---|---|---|
| a class is | a dataclass with `olv` marks | a class and its declaration | an annotated record or class | a struct with `#[derive(oliviadb::Node)]` |
| your own refusals | `raises=` | `raises` | `raises =` | `From<oliviadb::Error>` |
| calls | plain, or `AsyncEntityDb` | promises | block | block; `_async` over the native protocol |
| a server for tests | `OliviaDbServer` | `OliviaDbServer` | `OliviaDbServer` | `oliviadb dev` from the test |

Coming from JPA, SQLModel, TypeORM, Prisma or Diesel: [the words side by side](moving-from-orm.md).

## API reference

| Language | Reference |
|---|---|
| Rust | [docs.rs/oliviadb](https://docs.rs/oliviadb/latest/oliviadb/), module `model` |
| Java | [javadoc.io](https://javadoc.io/doc/com.olivia-db/oliviadb-client), package `com.oliviadb.client.model` |
| Python | [Python: API reference](python/reference.md), made from the docstrings (`help(oliviadb.model)`) |
| TypeScript | [TypeScript: API reference](typescript/reference.md), made from the JSDoc of the package |

## What the earlier interfaces stay for

Already on the generated client? Move an aggregate at a time: [Python](python/migrate.md), [TypeScript](typescript/migrate.md), [Java](java/migrate.md), [Rust](rust/migrate.md).

The model is added beside the typed client of 0.6 ([typed clients](../typed-clients.md),
`oliviadb codegen`): existing programs keep working. Use the typed client where the schema is owned
by someone else and you want only what your access profile grants; use your own classes where the
application owns the data.
