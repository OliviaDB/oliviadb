<!-- SPDX-License-Identifier: Apache-2.0 -->
# Starter templates

What it does: three small applications you can copy and start from. Each is a shop with a
[schema](schema-language.md), a generated [typed client](typed-clients.md), one transaction (an
order checks the balance, takes the money and records the order, all or none), notes about a
customer that can be searched ([agent state](agent-memory.md)), tests against a real server, and a
compose file with the released image.

To use your own classes as the model instead of a generated client, follow the framework's guide:
[FastAPI](sdk2/frameworks/fastapi.md), [Spring Boot](sdk2/frameworks/spring-boot.md),
[Next.js](sdk2/frameworks/nextjs.md).
Those pages hold complete applications too, and one in Rust ([axum](sdk2/frameworks/axum.md)); the
repository's CI builds and runs them.

| Template | Stack |
|---|---|
| [`templates/fastapi`](https://github.com/OliviaDB/oliviadb/tree/main/templates/fastapi) | Python, FastAPI |
| [`templates/spring-boot`](https://github.com/OliviaDB/oliviadb/tree/main/templates/spring-boot) | Java 21, Spring Boot ([starter](spring.md)) |
| [`templates/nextjs`](https://github.com/OliviaDB/oliviadb/tree/main/templates/nextjs) | TypeScript, Next.js (App Router) |

```sh
git clone https://github.com/OliviaDB/oliviadb
cp -r oliviadb/templates/fastapi my-app && cd my-app
echo "OLIVIADB_API_KEY=$(openssl rand -hex 24)" > .env
docker compose up -d --build --wait
docker compose run --rm --build test
```

The application needs three settings: `OLIVIADB_URL`, `OLIVIADB_API_KEY` and, for a private
certificate only, `OLIVIADB_CA_FILE` (`NODE_EXTRA_CA_CERTS` for Next.js). To run it against a
server you already have ([container image](docker.md), [Helm](kubernetes.md)), drop the compose
file's `oliviadb` and `certs` services and set them.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, start from the OliviaDB FastAPI template and change its
    schema to our domain. Keep the typed client generated and the tests running against a real
    server.
    ```
