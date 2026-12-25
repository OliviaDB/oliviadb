# Starter templates

Three small applications to start from. Each has a schema, a generated typed client, one
transaction, notes an agent can search, tests and a compose file that runs it with the released
OliviaDB image. Copy the directory; it needs nothing from the rest of this repository.

| Directory | Stack | Client |
|---|---|---|
| [`fastapi`](fastapi) | Python, FastAPI | `oliviadb` |
| [`spring-boot`](spring-boot) | Java 21, Spring Boot 4 | `oliviadb-spring-boot-starter` |
| [`nextjs`](nextjs) | TypeScript, Next.js (App Router) | `@olivia-db/client` |

`templates/check.sh` builds and tests them all; CI runs it (`.github/workflows/templates.yml`).
