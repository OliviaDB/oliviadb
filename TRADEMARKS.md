# Trademark policy (DRAFT)

_Plain-words summary: build on OliviaDB, fork it, sell it, say that you use it; do not call
a modified version OliviaDB, do not use the logo for your own product, do not suggest we
endorse you._

**Draft for the Licensor's and a lawyer's review; not in force until the Licensor adopts it (intended with the Apache-2.0 release).** The name is settled:
"OliviaDB", with the domain olivia-db.com and the logo in `docs/assets/logo.png`. Before
this policy takes effect the Licensor's lawyer checks the name and the logo for conflicts
and registers them where needed (see "Open for the Licensor"). The Licensor is The OliviaDB
Authors (`LICENSE`, `NOTICE`).

## Why

The open core, the specifications and the client libraries are licensed under the Apache
License 2.0 (`LICENSE`), and OliviaDB Enterprise under a commercial licence. Apache-2.0 lets
anyone use, change, fork and sell the code, but its section 6 ("Trademarks") says that it
gives no right to use the name, the logo or other marks of the licensor, except to
describe where the work comes from. This policy says in plain words what
may be done with the name and the logo, so that users can tell the Licensor's releases from
modified ones and a fork is never taken for OliviaDB.

## The marks

"OliviaDB" (also written "Olivia DB" or "olivia-db") and the OliviaDB logo
(`docs/assets/logo.png`: a tree whose roots end in a hexagon, above the word OliviaDB), as
names of the database, its releases and its services. Below, "the name".

## Allowed without asking

* Saying truthfully that something works with, connects to, or is built on OliviaDB ("a Go
  client for OliviaDB", "runs on OliviaDB", "compatible with the OliviaDB schema language").
* Distributing **unmodified** releases of the Licensor under the name, including in
  packages, container images and Linux distributions, as long as the build is from the
  Licensor's sources without changes.
* Naming the project in articles, talks, books, courses, benchmarks and comparisons.
* Implementations of the open formats in `spec/` may say they implement them ("reads
  OliviaDB unload format version 1").

## Not allowed without written permission

* **Using the name or the logo for a fork, a derivative or a product that includes modified
  OliviaDB code.** Apache-2.0 lets you fork the code; it does not let you call the fork
  OliviaDB or give it the logo.
* **Calling a modified version or a fork "OliviaDB"**, or a name that contains it or is
  confusingly similar ("OliviaDB Plus", "OpenOlivia", "OliviaDB-ng"). A fork must take another name
  and may say "based on OliviaDB".
* Offering a hosted or managed service under the name ("OliviaDB Cloud", "managed OliviaDB").
* Using the name in a company or product name, a domain name, or a social media handle.
* Suggesting that the Licensor endorses, certifies or supports something it does not
  (for example "OliviaDB-certified" without a certification programme of the Licensor).

## Compatibility claims

A product may say it is compatible with OliviaDB's APIs or formats only if it passes the
published conformance tests for that API or format (when they exist), and must name the
version it is compatible with.

## Contact

Requests for permission: legal@olivia-db.com.

## Open for the Licensor

* FOR THE LAWYER: clearance of the settled name "OliviaDB" and of the logo (conflicting
  marks, in particular other software and database products named Olivia), the domain
  olivia-db.com, and registration (classes, countries).
* Whether distributions that only patch packaging (paths, init scripts) may keep the
  name, as many open source projects allow.
* Conformance tests for compatibility claims (the reference-run replay and the open
  specifications are candidates).
