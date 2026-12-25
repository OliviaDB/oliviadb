# OliviaDB starter: Spring Boot

A small shop: customers with a balance, orders, and notes about a customer that can be searched.

```sh
echo "OLIVIADB_API_KEY=$(openssl rand -hex 24)" > .env     # keep it out of git
docker compose up -d --build --wait                        # http://localhost:8080
docker compose run --rm --build test
docker compose down                                        # add -v to delete the data
```

```sh
A=http://localhost:8080
curl -X POST $A/customers -H 'content-type: application/json' -d '{"id":"c1","name":"Ada","balance":"100.00"}'
curl -X POST $A/customers/c1/orders -H 'content-type: application/json' -d '{"number":"o-1","item":"keyboard","total":"30.00"}'
curl $A/customers/c1
curl -X POST $A/customers/c1/notes -H 'content-type: application/json' -d '{"text":"Prefers delivery on Fridays"}'
curl "$A/customers/c1/notes?q=delivery"
```

* **Schema:** `schema.olv`. The profile `app` lists everything the application may do.
* **Field numbers:** `schema.lock`, generated and committed with the schema. After you add a field run
  `oliviadb schema lock schema.olv`, then generate the client again.
* **Typed client:** `src/main/java/com/oliviadb/gen/`, generated. After a schema change run
  `oliviadb codegen schema.olv --lang java --profile app --out src/main/java`
  ([typed clients](https://docs.olivia-db.com/latest/typed-clients/)).
  Without the `oliviadb` binary, run it from the image, in this directory:

  ```sh
  docker run --rm --user "$(id -u):$(id -g)" -v "$PWD:/work" -w /work \
    --entrypoint oliviadb ghcr.io/oliviadb/oliviadb:0.7.0 \
    codegen schema.olv --lang java --profile app --out src/main/java
  ```

  On Linux, without `--user` the written files belong to the image's user (10001).
* **The transaction:** an order checks the balance, takes the money and records the order, all or
  none.
* **Agent memory:** notes are agent state under `("notes", <customer>)`, ranked by the server's
  embedder (word matching unless the server has an embedding model).
* **An external server:** the application reads `OLIVIADB_URL`, `OLIVIADB_API_KEY` and
  `OLIVIADB_CA_FILE` (only for a private certificate). Drop the `oliviadb` and `certs` services and set
  them; that server must serve `schema.olv` to the key's principal `app`.
* **Before production:** add your users' sign-in (the API accepts everyone), use your own
  certificate, and [back up the volume](https://docs.olivia-db.com/latest/docker/).
