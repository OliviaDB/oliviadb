<!-- SPDX-License-Identifier: Apache-2.0 -->
# Any other language

Rust, Java, Kotlin, TypeScript and Python have client libraries in which [your classes are the
model](index.md). Every other language reaches the same data, under the same schema and access
profile, in one of three ways:

| Way | Take it for | Reference |
|---|---|---|
| HTTP and JSON | every language with an HTTP client; everything the server does | [network API](../network-api.md) |
| the native protocol | a client of your own where many requests share one connection | [specification](../spec/native-protocol.md) |
| SQL, the PostgreSQL protocol | reading with drivers and BI tools your language already has | [SQL](../sql.md) |

## The same bank over HTTP

The calls are `curl`, so that each line carries over to any HTTP client. The schema, `bank.olv`:

<!-- test: guide-any-language/bank.olv -->
```text
schema bank version 1

aggregate Account {
  key number: string(12)
  owner: string(80)
  balance: decimal(12,2)
  condition funds: after balance >= 0
  child Posting [ref: string(36)] unique {
    amount: decimal(12,2)
  }
}

profile app for service "dev" {
  consistency strong
  idempotency keep 1d
  get Account/{id}/**
  insert Account
  update Account/{id}
  insert Account/{id}/Posting
  list Account/{id}/Posting limit 100
}
```

A server for your own machine, with a key in `oliviadb-dev/api-key`:

<!-- test: guide-any-language/01-server.sh -->
```sh
oliviadb dev bank.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

<!-- test: guide-any-language/02-calls.sh -->
```sh
url=http://127.0.0.1:8443
auth="Authorization: Token $(cat oliviadb-dev/api-key)"
json='Content-Type: application/json'

# Insert: 201. The same again: 409.
for i in 1 2; do
  curl -s -o /dev/null -w '%{http_code}\n' -H "$auth" -H "$json" "$url/v1/aggregates/Account/A-1" \
    -d '{"fields":{"owner":"Ann","balance":"100.00"}}'
done

# One transaction: change the balance, require the condition, add the posting. All or none.
withdraw() {
  curl -s -o /dev/null -w '%{http_code}\n' -H "$auth" -H "$json" -H "Idempotency-Key: $1" "$url/v1/txn" -d "{\"ops\":[
    {\"op\":\"update\",\"path\":\"Account/A-1\",\"add\":{\"balance\":\"-$2\"},\"require\":[\"funds\"]},
    {\"op\":\"insert\",\"path\":\"Account/A-1/Posting/$1\",\"fields\":{\"amount\":\"-$2\"}}]}"
}
withdraw w-1 30.00
withdraw w-1 30.00
withdraw w-2 500.00

# Read the account, then its postings.
curl -s -H "$auth" "$url/v1/aggregates/Account/A-1" | grep -o '"balance":"[^"]*"'
curl -s -H "$auth" "$url/v1/aggregates/Account/A-1/Posting?limit=100" | grep -o '"amount":"[^"]*"'
```

It prints a status for each write, then the balance and the one posting:

<!-- test: guide-any-language/02-calls.out -->
```text
201
409
200
200
412
"balance":"70.00"
"amount":"-30.00"
```

## What a client of your own has to do

* **Send decimals, dates and timestamps as strings**, and integers beyond 2^53 too.
* **A transaction is one request** (`POST /v1/txn`): all of it or nothing. Guard what you read with
  `{"op": "unchanged", "path": p, "since": version}`; on 412 read again and build it again.
* **Send writes with an `Idempotency-Key`**: the same request again is done once (above, `w-1`).
* **Read the error**, a problem document with `status`, `type` and `retryable`: send again only what
  says it may be; after a 504, or no answer, read before you write again.
* **Page** by passing `next` back as `after` until it is `null`.
* Types for your requests: the server's `/v1/openapi.json`, or `oliviadb codegen bank.olv --lang
  openapi --profile app`.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, write a small OliviaDB client in <language> over the HTTP API:
    insert, read, one transaction with a condition and an idempotency key, and the listing with its
    cursor. Run it against `oliviadb dev` and show me the output.
    ```
