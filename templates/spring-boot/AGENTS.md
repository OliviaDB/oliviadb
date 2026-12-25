# For coding agents

* `schema.olv` is the source of truth; the generated client (`src/main/java/com/oliviadb/gen/`) is not edited by hand.
* The API key stays on the server side. Never give it to a browser, never commit `.env`.
* Changes that belong together go in one transaction.
* Test with `docker compose run --rm --build test` against the real server, not a mock.
* OliviaDB's agent skills (`oliviadb-develop`, `oliviadb-operate`):
  https://docs.olivia-db.com/latest/skills/
