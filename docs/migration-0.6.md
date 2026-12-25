# Moving to the 0.6 typed API (API 2)

The 0.6 typed facade is added beside the 0.5 one, which stays as it is. Generated code of 0.5 keeps working against 0.6 clients and servers:
the generated code itself, not always the application code around it (Rust `db.update(..)` needs
`.send()`, a Spring application may need changes: see [Upgrading to 0.6.0](upgrade-0.6.md)).
This page says what is available now, what each language still does, and how to move. It is written for
the people who maintain applications on generated code.

## What exists today

* `oliviadb codegen --api 2 --lang rust --profile NAME` (or `--admin` for the whole schema with every
  grant) writes the types of the new facade: a key type per node type, one read type per distinct read
  shape of the profile, a draft for each insert the profile may do and a patch for each update it may do.
* A field a read does not show is not a member of that read type. A field the profile shows masked is a
  `Masked` value: display text, never a value of the plain type, and nothing that can be written back.
  Optional is a separate fact: an optional field is an `Option`, so a missing field and a null cannot be
  confused.
* A draft and a patch carry only the fields of the write grant. A patch clears a field only if the schema
  lets it be empty; clearing a required field is refused before anything is sent.
* `oliviadb::v2` of the Rust SDK has the pieces these types stand on: `Version` (unsigned, kept exactly),
  `Decimal` (any precision), `Reported`, the key-text codec (a `~` is percent-encoded), the retry
  controller with its single deadline and send ceiling, and the wire forms.
* `--api 2 --lang ts`, `--lang python` and `--lang java` write the same types: TypeScript interfaces
  with `fromWire`/`toFields`, Python keyword-only frozen dataclasses, a Java class of records. Each SDK
  has the same pieces as Rust under `@olivia-db/client/v2`, `oliviadb.v2` and `com.oliviadb.client.v2`.
* A `variant` is a sum type in all four languages: a Rust enum, a TypeScript union tagged by `case`, a
  Python union of one frozen class per case, a Java sealed interface of records. The fields of one case
  are read, drafted and patched only with that case: a patch sets the discriminator and the case
  together, the discriminator cannot be cleared, and a grant on case fields without the discriminator is
  refused when the code is generated.

What API 2 does not do yet is listed in
[API 1 and API 2 today](typed-clients.md#api-1-and-api-2-today); code that needs it stays on API 1.

## The pieces in code

These run in each SDK without a server (the documentation's snippet runner executes them with the SDK
checkout). A version of 2^53 + 1 is kept exactly, a decimal keeps its scale and is never a float, and a
key part that holds a `/` is percent-encoded.

<!-- test: rust/v2.rs -->
```rust
use oliviadb::v2::{keytext, Decimal, Version};

fn main() {
    assert_eq!(Version::parse("9007199254740993").unwrap().to_string(), "9007199254740993");
    assert!(Version::parse("01").is_err());
    let sum = Decimal::parse("1.50").unwrap().try_add(&Decimal::parse("0.25").unwrap()).unwrap();
    assert_eq!(sum.to_string(), "1.75");
    assert_eq!(keytext::encode(vec![vec!["C1"], vec!["a/b"]]), "C1/a%2Fb");
    println!("v2 ok");
}
```

<!-- test: js/v2.mjs -->
```js
import { Decimal, Version, encodeKey, parseJson } from "@olivia-db/client/v2";

const answer = parseJson('{"version": 9007199254740993}');
if (Version.member(answer, "version").toString() !== "9007199254740993") throw new Error("version");
if (Decimal.parse("1.50").add(Decimal.parse("0.25")).toString() !== "1.75") throw new Error("decimal");
if (encodeKey([["C1"], ["a/b"]]) !== "C1/a%2Fb") throw new Error("key");
console.log("v2 ok");
```

<!-- test: python/v2.py -->
```python
from oliviadb import v2

answer = v2.loads('{"version": 9007199254740993}')
assert str(v2.Version.member(answer, "version")) == "9007199254740993"
assert str(v2.dec_add(v2.dec_parse("1.50"), v2.dec_parse("0.25"))) == "1.75"
assert v2.encode_key([["C1"], ["a/b"]]) == "C1/a%2Fb"
print("v2 ok")
```

<!-- test: java/V2.java -->
```java
import com.fasterxml.jackson.databind.ObjectMapper;
import com.oliviadb.client.v2.Decimals;
import com.oliviadb.client.v2.KeyText;
import com.oliviadb.client.v2.Version;
import java.util.List;

public class V2 {
    public static void main(String[] args) throws Exception {
        var answer = new ObjectMapper().readTree("{\"version\": 9007199254740993}");
        check(Version.member(answer, "version").toString().equals("9007199254740993"));
        check(Decimals.add(Decimals.parse("1.50"), Decimals.parse("0.25")).toPlainString().equals("1.75"));
        check(KeyText.encode(List.of(List.of("C1"), List.of("a/b"))).equals("C1/a%2Fb"));
        System.out.println("v2 ok");
    }

    static void check(boolean ok) {
        if (!ok) {
            throw new AssertionError();
        }
    }
}
```

## Fixes in the 0.5 facade that arrive with 0.6 codegen

* **A path of the same type with another key (#343).** `node()` of a generated model now refuses a path
  whose key is not the key the model holds (TypeScript, Python, Java). A model read from a request body
  can no longer steer a write to another node of its type. A model that carries a path it did not read
  from the server is still a trust boundary: read the node again with its key instead of building it.
* **A field the profile does not grant (#339).** `update_checked` and `updateChecked` of code generated
  for 0.6 refuse a change to a field the update grant does not list, before anything is sent (Python and
  Java). Older generated code leaves it to the server's 403 at commit.
* **The JSON Schema of TypeScript (#270).** `New<Type>Schema` is the schema of the form the network API
  takes: wire names, a variant's case fields beside the others, bounded integer strings. The function
  `new<Type>Json(node)` makes that form from the generated interface's value. `stringify` of the interface
  does not: it writes the interface's shape.

## One collection member, `items` (#259)

Four routes named their collection differently: a listing answers `nodes`, `batchGet` answers
`results[].node`, `lookup` and `find` answer `results[].root`, memory `facts/list` answers `facts`.
0.6 adds one canonical shape, and nothing breaks:

* Ask for it with `?shape=v2` or `Accept: application/vnd.oliviadb.v2+json`. Every collection is then
  `items` (with `next` where the route pages): `nodes`, `results` and `facts` become `items`, a
  lookup's `root` becomes `node`, and the `text` copy of the memory answer is left out. `shape=v1` and
  any other value: `v1` is the old shape, anything else is 422.
* Without it the old members stay as they were, and the answer carries `Deprecation: true`. A node
  read, a tree and a count are not collections and are unchanged. The old shape is removed in a later
  minor version; the generated clients may move to `shape=v2` then.
* Three routes have a second spelling, one handler each: `POST /v1/aggregates:batch-get`,
  `POST /v1/admin/aggregates:erase` and `POST /v1/admin/subjects:erase`. The first spellings stay.

## Listings: what API 1 keeps

API 2 has one listing (`list..` functions, [Listings of API 2](typed-clients.md#listings-of-api-2)). API 1 is
unchanged apart from `one_state` and `snapshot="required"`, so these remain there and are reasons to move:

* **Java:** a range of an index (`RangeReq`) has no `Cursor`, no iteration over its pages and no asynchronous form,
  and `lookup` of a non-unique index gives the first page only. `Cursor` of a listing is neither opaque nor checked
  against its listing, and `after(Object...)`, `afterNext(String)` and `resume(String)` are three ways to go on.
* **All languages:** `from`, `to` and `after` take untyped key parts.
* **TypeScript:** `RangeOptions` takes `after: { next }` where a listing also takes `cursor`.
* **Rust:** `Client::find` takes only a `limit`.

## How to move

1. Keep generating API 1 if your program needs anything listed in
   [API 1 and API 2 today](typed-clients.md#api-1-and-api-2-today): API 2 is not complete yet.
2. For Rust, generate API 2 into a separate crate and read its types next to the old ones; the two do not
   share names with the 0.5 module `oliviadb::dsl`.
3. Replace models that you build by hand and send back by drafts and patches: they cannot carry a path.
4. Use `Masked` only for display. If you need the plain value, the profile has to show it plain.

Each change is recorded in the changelog with the issue it answers.
