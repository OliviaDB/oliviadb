<!-- SPDX-License-Identifier: Apache-2.0 -->
# Coming from an ORM

If you know JPA, SQLModel, TypeORM, Prisma or Diesel, most of the words carry over. Three things do
not, and they decide how you model:

1. **The unit is the aggregate, not the table.** A root and what belongs to it are stored, read and
   changed together. Ask what changes together; that is one aggregate.
2. **Nothing is loaded behind your back.** There is no lazy loading: a read names the children it
   wants. A reference to another aggregate is a value you read when you need it.
3. **A transaction reads first, then writes.** Its writes go as one request at the end.

| In your ORM | Here |
|---|---|
| table or entity | an aggregate, or a child of one |
| primary key | the key; a child's key is unique under its parent |
| foreign key to the owner, one-to-many with cascade | a child collection |
| foreign key to something else, many-to-one | a `Ref` |
| join | read the aggregate with its children; follow a `Ref` with a second read |
| check constraint | a declared condition, which a write asks for |
| unique constraint | a unique index |
| optimistic lock column | nothing to declare: `save` is guarded by the node's version |
| session, unit of work, dirty checking | none: `save` sends what changed in that object |
| migration scripts | the schema comes from the classes and is planned against the deployed one |
| counts and sums | the queries of the [client](../queries.md), beside the model |

## The calls

| You did | JPA | SQLModel | TypeORM or Prisma | Diesel | Here |
|---|---|---|---|---|---|
| read by id | `find` | `session.get` | `findOneBy`, `findUnique` | `find` | `get`, `find` |
| read by another key | derived query | `select().where` | `findOneBy`, `findUnique` | `filter` | `find_by` on a unique index |
| list a parent's rows | relationship | relationship | `relations`, `include` | `belonging_to` | `list(parent)` |
| insert | `persist` | `add` | `insert`, `create` | `insert_into` | `insert`, `insert_under` |
| change one row | dirty checking | `add`, `commit` | `save`, `update` | `update().set` | `save` |
| transaction | `@Transactional` | `session.begin` | `$transaction` | `transaction` | `run_txn` |

The names in the last column are Python's and Rust's; TypeScript and Java write them `findBy`,
`insertUnder`, `runTxn`.

## Which page next

* JPA and Hibernate: [Java model](java/model.md), [Spring Boot](frameworks/spring-boot.md#coming-from-spring-data-jpa).
* SQLModel and SQLAlchemy: [Python model](python/model.md), [FastAPI](frameworks/fastapi.md).
* TypeORM and Prisma: [TypeScript model](typescript/model.md), [NestJS](frameworks/nestjs.md), [Next.js](frameworks/nextjs.md).
* Diesel: [Rust model](rust/model.md), [axum](frameworks/axum.md).

There is no tool that converts an ORM's entities: write the classes for one aggregate, load its data
with `insert` from your old store, and move the use cases that change it.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, read our ORM entities and propose the aggregates: what changes
    together, which relations are children and which are references, and which rules become conditions
    or unique indexes. Do not write code yet; show me the proposal.
    ```
