<!-- SPDX-License-Identifier: Apache-2.0 -->
# Python: API reference

Every public name of the `oliviadb` package, by module, made from its docstrings (`help()` shows the
same text). Start with the [guide](start.md); this page is for looking a name up. The DL/I packages
are in [DL/I by language](../../dli-api-by-language.md), the framework adapters on
[their pages](../../framework-adapters.md).

## Module `oliviadb`

Client for OliviaDB's network API (spec/oliviadb-api.openapi.json): agent memory and layer-1
reads over HTTPS. Standard library only.

    from oliviadb import OliviaDbClient
    oliviadb = OliviaDbClient("https://oliviadb.example:8443", token="...")       # OAuth access token
    oliviadb = OliviaDbClient("http://127.0.0.1:8080", api_key="dev-key")    # development key
    oliviadb.remember(thread="t1", text="Ann works at Acme.", step_id="s1",
                 facts=\[{"entity": "Ann", "attr": "employer", "value": "Acme"}])
    pack = oliviadb.recall("Where does Ann work?", budget=500)
    print(pack\["text"])

Request arguments and results are those of the MCP tools of the same name; errors are
raised as OliviaDbError (an RFC 9457 problem document), retried when the server says they are
retryable. Transaction times, fact ids and cursors above 2**53 - 1 arrive as decimal
strings (for clients whose numbers are doubles); ``int(x)`` gives the exact value, and
arguments take either form.

### `oliviadb.RequestEvent`

```python
class RequestEvent
```

What a request did, given to the ``on_request`` hook of a client when the request ends
(OliviaDB/oliviadb#111): for logs, metrics and spans. ``status`` is the HTTP status of the
answer (200 for a native answer that carried rows), ``error`` the ``OliviaDbError`` it ended
with, if any (``status`` is then the error's). ``traceparent`` is the W3C Trace Context header
the request carried, the one the server's own spans are children of. The hook runs on the
calling thread after the request; an exception it raises is swallowed (a hook cannot fail a
request). Retries inside one call are one event.

#### `RequestEvent.path_template`

```python
path_template: str  # property
```

The path with every key replaced (``/v1/aggregates/Customer/{key}/Account/{key}``): the
form a span name or a metric label may carry, since a key can be personal data.

#### `RequestEvent.outcome_unknown`

```python
outcome_unknown: bool  # property
```

The write was sent and its answer did not come: read before sending it again.

### `oliviadb.RetryEvent`

```python
class RetryEvent
```

A request that was not done and is sent again (OliviaDB/oliviadb#111), given to the
``on_retry`` hook of an ``OliviaDbClient`` before the client waits and goes on. ``attempt`` is
the attempt that failed, from 1; ``error`` why it is sent again (a retryable answer, or no
connection to the node); ``wait`` how long the client sleeps first, in seconds (0: another node is
tried at once). The path names its keys: use ``path_template`` for a label.

#### `RetryEvent.path_template`

```python
path_template: str  # property
```

The request path with every key replaced by ``{key}`` (safe for metric labels and span names).

### `oliviadb.ReconnectEvent`

```python
class ReconnectEvent
```

A native connection made again after the one in use ended, or an attempt to that failed
(OliviaDB/oliviadb#111): given to ``add_reconnect_listener`` hooks of the reconnecting clients.
``failures`` is the number of connects that failed in a row before this one; ``error`` is ``None``
when it connected, else why this connect failed (the call that wanted it raises it).

### `oliviadb.path_template`

```python
def path_template(path: str) -> str
```

A request path without its keys (OliviaDB/oliviadb#111): in an aggregate path
(``/v1/aggregates/Customer/C1/Account/A2``, or a native request's ``/Customer/C1``) the type
names stay and each key becomes ``{key}``; of any other route (``/v1/memory/...``) the first two
segments stay and the rest is ``{...}``. The query string is dropped.


```pycon
>>> path_template("/v1/aggregates/Customer/C1/Account/A2?as_of=10")
'/v1/aggregates/Customer/{key}/Account/{key}'
```

### `oliviadb.new_traceparent`

```python
def new_traceparent(sampled: bool=False) -> str
```

A fresh W3C ``traceparent`` (``00-<trace id>-<parent id>-<flags>``, W3C Trace Context 3.2):
random 16-byte trace id and 8-byte parent id, never all zero. ``sampled`` sets the flag that
asks the server to record the trace.

### `oliviadb.otel_traceparent`

```python
def otel_traceparent() -> str | None
```

The ``traceparent`` of the current OpenTelemetry context (OliviaDB/oliviadb#111), as a
``traceparent=`` source: ``OliviaDbClient(url, token=t, traceparent=otel_traceparent)``. It asks the
configured propagator of ``opentelemetry-api`` (W3C Trace Context by default) to write the current
context, so the server's spans are children of the caller's current span. ``None`` (no header)
when ``opentelemetry-api`` is not installed or there is no valid current span.

### `oliviadb.OliviaDbError`

```python
class OliviaDbError(Exception)
```

A problem document returned by the server, or a failure to get an answer.

``OliviaDbError.of(status, problem)`` gives the subclass a caller can handle apart:
``NotFoundError``, ``ConflictError``, ``PreconditionFailedError``, ``ForbiddenError``,
``AuthenticationError`` (401), ``InvalidRequestError``, ``UnavailableError`` (not done:
sending it again is safe) and
``OutcomeUnknownError`` (a write that was sent and whose answer did not come: read before you
write again). Refusals that say more are subclasses of those: ``ConditionFailedError`` (a
``where`` or ``after`` of the write did not hold), ``StaleRecordError`` (the node changed since
``if_version``), ``NotYetVisibleError`` (412), ``DuplicateKeyError``, ``UniqueViolationError``,
``ReferencedError`` and ``IdempotencyConflictError`` (409), ``GoneError`` (410);
``IntegrityError`` is the base of the ones about the data (``ConditionFailedError``,
``DuplicateKeyError``, ``UniqueViolationError``, ``ReferencedError``). The problem's members are
``index``, ``existing``, ``grant``, ``limit``, ``field``, ``target``, ``op_index``, ``reason``,
``path``, ``phase``, ``condition_name``, ``condition_index``, ``since`` and ``scope``.

#### `OliviaDbError.of`

```python
@staticmethod
def of(status: int, problem: dict[str, Any]) -> OliviaDbError
```

The error of an answer, of the subclass its status and type say.

#### `OliviaDbError.refuses_as_of`

```python
refuses_as_of: bool  # property
```

Whether this is the 403 of a read as of a version (or time) on a profile that does not say
``as_of allowed``: the read can be made again without ``as_of`` and sees the current data
(OliviaDB/oliviadb#252).

#### `OliviaDbError.index`

```python
index: str | None  # property
```

The index the problem names (a unique index that holds the key, an unknown index).

#### `OliviaDbError.existing`

```python
existing: str | None  # property
```

The node that already holds the key (a conflict on insert).

#### `OliviaDbError.grant`

```python
grant: str | None  # property
```

The grant that refused the request (403).

#### `OliviaDbError.limit`

```python
limit: int | None  # property
```

The limit that was exceeded (a listing above the grant's ``limit``).

#### `OliviaDbError.field`

```python
field: str | None  # property
```

The field a validation failure is about.

#### `OliviaDbError.target`

```python
target: str | None  # property
```

The target a reference points to that does not exist, or that blocks a delete.

#### `OliviaDbError.op_index`

```python
op_index: int | None  # property
```

The place of the refused operation in the transaction's ``ops`` (a single write is operation
0), or ``None`` when the problem names none. Not the member ``op`` of a failed ``check``, which is
the comparison (spec ``native-protocol.md`` 4.11).

#### `OliviaDbError.reason`

```python
reason: str | None  # property
```

Why, in the server's stable word (``exists``, ``unique-index``, ``referenced``, ``changed``,
...); a word this client does not know is returned as it is. Branch on the type and this, never
on ``detail``.

#### `OliviaDbError.path`

```python
path: str | None  # property
```

The node the problem is about.

#### `OliviaDbError.phase`

```python
phase: str | None  # property
```

``where`` or ``after``: which condition list of the operation failed (``condition-failed``).

#### `OliviaDbError.condition_name`

```python
condition_name: str | None  # property
```

The name the caller gave the condition that failed (``Named``).

#### `OliviaDbError.condition_index`

```python
condition_index: int | None  # property
```

The place of the failed condition in its ``where`` or ``after`` list (the problem's ``condition``).

#### `OliviaDbError.since`

```python
since: str | None  # property
```

The version an ``if_version`` guard named (reason ``changed``), as the server wrote it.

#### `OliviaDbError.scope`

```python
scope: str | None  # property
```

``node`` or ``aggregate``: what a version guard covered.

### `oliviadb.NotFoundError`

```python
class NotFoundError(OliviaDbError)
```

404: no such node, index entry or route.


```pycon
>>> err = OliviaDbError.of(404, {"type": "not-found", "detail": "no such node"})
>>> isinstance(err, NotFoundError) and err.status == 404
True
```

### `oliviadb.ConflictError`

```python
class ConflictError(OliviaDbError)
```

409: the node exists already, a unique index holds the key, a reference blocks the delete.

#### `ConflictError.conflicts`

```python
conflicts: list[dict[str, Any]]  # property
```

Every ``exists`` and ``unique-index`` conflict of the refused transaction (``op_index``,
``reason``, ``path``, ``existing``, ``index``), in the order of its operations, at most 32; empty
when the server does not send them (spec ``native-protocol.md`` 4.11, ``errors.conflicts``).

#### `ConflictError.expected_revision`

```python
expected_revision: int | None  # property
```

On a version conflict of a state write: the revision the write named.

#### `ConflictError.actual_revision`

```python
actual_revision: int | None  # property
```

On a version conflict of a state write: the revision the document has.

### `oliviadb.PreconditionFailedError`

```python
class PreconditionFailedError(OliviaDbError)
```

412: the node changed since the version the write named (``expected_version``).

### `oliviadb.StaleRecordError`

```python
class StaleRecordError(PreconditionFailedError)
```

412, reason ``changed``: the node (with ``scope`` ``aggregate`` its subtree) changed since the
version ``if_version`` named (``since``): a lost update; read again and retry.

### `oliviadb.NotYetVisibleError`

```python
class NotYetVisibleError(PreconditionFailedError)
```

412 ``not-yet-visible``: the ``as_of`` is still to come (or a version newer than the transaction
reads); asking again once it has passed succeeds.

### `oliviadb.IdempotencyConflictError`

```python
class IdempotencyConflictError(ConflictError)
```

409 ``idempotency-conflict``: the idempotency key was used with another request.

### `oliviadb.GoneError`

```python
class GoneError(OliviaDbError)
```

410: the version asked for is older than the history kept.

### `oliviadb.ForbiddenError`

```python
class ForbiddenError(OliviaDbError)
```

403: no grant covers the request.

### `oliviadb.AuthenticationError`

```python
class AuthenticationError(OliviaDbError)
```

401: the credential does not authenticate. Sending it again fails again.

### `oliviadb.InvalidRequestError`

```python
class InvalidRequestError(OliviaDbError)
```

400 or 422: the request is not valid.

### `oliviadb.NotSupportedError`

```python
class NotSupportedError(InvalidRequestError)
```

The server is older than the call needs; nothing was written.

### `oliviadb.UnavailableError`

```python
class UnavailableError(OliviaDbError)
```

429 or 503, or a request that never left (no connection): not done, sending it again is safe. A
request that was sent and got no answer is never this: it is ``OutcomeUnknownError``, also a transaction
under an idempotency key (it is safe to send again under its key, but the first copy may have
committed, OliviaDB/oliviadb#659).

### `oliviadb.ConnectionClosedError`

```python
class ConnectionClosedError(UnavailableError)
```

This client or connection is closed: no later request on it can succeed, so ``retryable`` is
false. The request was not done. Connect again, or use ``ReconnectingNativeClient`` /
``ReconnectingAsyncNativeClient``, which do that themselves.

### `oliviadb.RateLimitedError`

```python
class RateLimitedError(UnavailableError)
```

429: the server's rate limit; the request was not done.

### `oliviadb.TooLargeError`

```python
class TooLargeError(OliviaDbError)
```

413: the request or the transaction is larger than allowed (``limit``); nothing was written.

### `oliviadb.IntegrityError`

```python
class IntegrityError(OliviaDbError)
```

The base of the refusals about the data: ``ConditionFailedError``, ``DuplicateKeyError``,
``UniqueViolationError`` and ``ReferencedError`` (each also the class its status gave).

### `oliviadb.DuplicateKeyError`

```python
class DuplicateKeyError(IntegrityError, ConflictError)
```

409, reason ``exists``: a node with this key is there already (``existing``, ``path``).

### `oliviadb.UniqueViolationError`

```python
class UniqueViolationError(IntegrityError, ConflictError)
```

409, reason ``unique-index``: a unique index holds the key (``index``, ``existing``).

### `oliviadb.ReferencedError`

```python
class ReferencedError(IntegrityError, ConflictError)
```

409, reason ``referenced``: a reference blocks the delete (``target``).

### `oliviadb.ConditionFailedError`

```python
class ConditionFailedError(IntegrityError, PreconditionFailedError)
```

412 ``condition-failed``: a ``where`` or ``after`` condition of the write did not hold. A
refusal of the data (the condition would fail again), not a lost update: ``Db.run_txn`` does not
run its function again. ``phase``, ``condition_name``, ``condition_index``, ``op_index``, ``path``;
``field``, ``op`` and ``expected`` in ``problem`` when the failed condition is a plain comparison.

#### `ConditionFailedError.failed`

```python
def failed(condition: Any) -> bool
```

Whether ``condition`` (a ``v2.Condition``) is the one of the version 2 write that did not hold:
matched by what it says, so the application keeps a condition as a value and writes no name
(OliviaDB/oliviadb#321).

### `oliviadb.OutcomeUnknownError`

```python
class OutcomeUnknownError(OliviaDbError)
```

504, or a write that was sent and whose answer did not come (timeout, connection lost): it may
or may not have been applied. Read before sending it again, or ask with `txn_id`.


```pycon
>>> err = OliviaDbError.of(504, {"type": "timeout", "detail": "timed out"})
>>> isinstance(err, OutcomeUnknownError)
True
```

#### `OutcomeUnknownError.txn_id`

```python
txn_id: str | None  # property
```

The write's transaction handle (capability ``txn.id``): ``outcome(txn_id)`` says what
became of it.

#### `OutcomeUnknownError.version`

```python
version: int | None  # property
```

The version the write is in on the node that answered, when the server said.

### `oliviadb.Event`

```python
class Event
```

One change seen by a watch (server-sent event).

### `oliviadb.ChangeEvents`

```python
class ChangeEvents
```

The change stream of ``GET /v1/changes`` as server-sent events, opened by
`OliviaDbClient.change_stream`: iterate it for the records (``Event``, the id the position).
``start_position`` is the position the stream starts after, as the server fixed it (the ``started``
event, spec native-protocol.md 4); ``None`` when the server did not say. ``close()`` ends it. A
stream the server ends with an ``error`` event (it shuts down, or the credential no longer
authenticates) raises that problem; open it again after the last position when it is retryable.

A change stream never ends by itself: a connection that is lost, or closed by anything but
``close()``, raises a retryable ``UnavailableError``. Iteration ends only after ``close()``, or
after the problem was raised.

#### `ChangeEvents.start_confirmed`

```python
start_confirmed: bool  # property
```

Whether the server acknowledged the start (``start_position`` is not ``None``).

#### `ChangeEvents.close`

```python
def close() -> None
```

Ends the stream; a blocked iteration ends when the connection drops.

### `oliviadb.OliviaDbClient`

```python
class OliviaDbClient
```

Client of the network API over HTTPS.

Thread-safe: create one per process (per installation) and share it across threads. It keeps
up to ``pool_size`` idle connections per node open (HTTP keep-alive, ``http.client``), so a
request does not pay a TCP and TLS handshake each time and the server sees few connections;
a connection that was idle for more than 30 s or that the server closed is not reused, and a
request that never left is not counted as sent. ``close()`` (or ``with``) closes them; the
next request after a server restart connects again, and with several nodes a refused
connection or a retryable 503 moves the client to the primary (failover). A node that the
environment's proxy settings (``https_proxy``) route through a proxy is reached through
``urllib``, one connection per request, as before. Redirects are not followed. Calls block the
calling thread; from asyncio use ``asyncio.to_thread``. Under a web framework, one client per
process is enough; for a service that makes many small requests the native protocol
(``oliviadb.native``) is still faster, since it multiplexes requests on one connection.

#### `OliviaDbClient.auth`

```python
auth: str  # property
```

The ``Authorization`` header of the next request.

#### `OliviaDbClient.add_retry_listener`

```python
def add_retry_listener(fn: Callable[[RetryEvent], None]) -> OliviaDbClient
```

Another ``RetryEvent`` hook next to ``on_retry`` (OliviaDB/oliviadb#111).

#### `OliviaDbClient.remove_retry_listener`

```python
def remove_retry_listener(fn: Callable[[RetryEvent], None]) -> OliviaDbClient
```

Remove a retry listener previously added with `add_retry_listener` (or ``on_retry``).
Returns the client.

#### `OliviaDbClient.add_listener`

```python
def add_listener(fn: Callable[[RequestEvent], None]) -> OliviaDbClient
```

Another hook for ``RequestEvent``s next to ``on_request`` (OliviaDB/oliviadb#111): several
listeners (a logger, a metrics counter, a tracer) each hear every request, in the order
added; one that raises does not keep the others from hearing it. Returns the client.

#### `OliviaDbClient.remove_listener`

```python
def remove_listener(fn: Callable[[RequestEvent], None]) -> OliviaDbClient
```

Removes a hook added with ``add_listener`` (or the ``on_request`` one itself).

#### `OliviaDbClient.outcome`

```python
def outcome(txn_id: str) -> dict[str, Any]
```

What became of the write with this handle (spec ``native-protocol.md`` 4.15): ``state``
``committed`` (with ``results``, ``version``), ``refused`` (with ``problem``) or ``never``.
``never`` closes the handle: a first request still on its way is then refused. A ``ConflictError``
that is retryable (``in-progress``), a 503 or a 504 is no outcome: ask again.

#### `OliviaDbClient.close`

```python
def close() -> None
```

Ends the client: its idle connections are closed and later requests raise
``UnavailableError``. Also ``with OliviaDbClient(..) as c``.

#### `OliviaDbClient.request`

```python
def request(method: str, path: str, body: dict[str, Any] | None=None) -> dict[str, Any]
```

Any route of the network API: ``path`` from ``/v1``, with its query, already encoded.
The answer's JSON object; a failure raises OliviaDbError after the client's retries and
failover. The typed models and queries (``oliviadb.dsl``) send their requests through it.

#### `OliviaDbClient.find`

```python
def find(type: str, by: Sequence[str], key: Sequence[str], params: Mapping[str, str] | None=None) -> dict[str, Any]
```

``GET /v1/find/{type}``: ask a node type (its path, ``Customer/Card``) by the value of the
fields ``by``; the server chooses the index (no synchronous index of the type that starts
with those fields: 422 ``no-index``, never a scan). The answer of a lookup, whose ``index``
names the index used; ``params`` are those of a lookup (``limit``, ``after``, ``from``,
``to``, ``prefix``, ``count``).

#### `OliviaDbClient.remember`

```python
def remember(thread: str, text: str, step_id: str | None=None, entities: list[str] | None=None, facts: list[dict[str, Any]] | None=None, durability: str | None=None, visibility: str | None=None) -> dict[str, Any]
```

Write an episode and its facts; idempotent per step_id (the ``Idempotency-Key``): sent
again after a lost answer, the server replays the first call's result. Without a step_id
it would write twice, so it is not sent again.


```pycon
>>> import os
>>> with OliviaDbClient(
...     os.environ["OLIVIADB_SERVER_URL"],
...     api_key=os.environ["OLIVIADB_API_KEY"],
...     timeout=10.0,
...     retries=2,
... ) as c:
...     w = c.remember("doctest-thread", "Customer prefers email", step_id="doc-mem-1")
...     r = c.recall("email preference", thread="doctest-thread")
...     isinstance(w, dict) and "text" in r and "items" in r
True
```

#### `OliviaDbClient.recall`

```python
def recall(query: str, budget: int=1000, thread: str | None=None, valid_at: int | str | None=None, known_at: int | str | None=None, min_ts: int | str | None=None, already: list[str] | None=None, thread_only: bool | None=None) -> dict[str, Any]
```

Context for a query within a token budget: {"text", "pack", "items", "tokens", ...}.

``thread`` favours that thread's recent episodes; with ``thread_only=True`` only its
episodes enter the pack (facts and digests carry no thread and are left out). A server
older than 0.6.0 refuses ``thread_only`` (412, ``unknown argument thread_only``).

#### `OliviaDbClient.expand`

```python
def expand(pack: str, ref: str) -> dict[str, Any]
```

Expand one item reference from a previous `recall` pack (``POST /v1/memory/expand``).

Returns the full episode or fact behind ``ref``. Raises `NotFoundError` (404) when
``pack`` or ``ref`` is unknown.

#### `OliviaDbClient.feedback`

```python
def feedback(pack: str, used_refs: list[str] | None=None, answer: str | None=None, outcome: str | None=None) -> dict[str, Any]
```

Record which recalled items were used and the call's outcome (``POST /v1/memory/feedback``).

``pack`` is the pack id returned by `recall`; ``used_refs``, ``answer`` and ``outcome``
are optional and omitted when ``None``. Raises `OliviaDbError` when the server refuses
the request.

#### `OliviaDbClient.assert_fact`

```python
def assert_fact(entity: str, attr: str, value: str, evidence: str | None=None, expected_version: int | str | None=None) -> dict[str, Any]
```

Assert a fact ``(entity, attr, value)`` in agent memory (``POST /v1/memory/facts``).

``evidence`` attaches supporting text. ``expected_version`` guards against concurrent changes
to the scope's history (412 `PreconditionFailedError` on mismatch). Needs the
``memory`` key scope.

#### `OliviaDbClient.retract`

```python
def retract(fact_id: int | str, reason: str | None=None) -> dict[str, Any]
```

Retract a previously asserted fact by id (``POST /v1/memory/facts/retract``).

``fact_id`` accepts an integer or decimal string. Needs the ``memory`` key scope; raises
`NotFoundError` (404) when the fact does not exist.

#### `OliviaDbClient.consolidate`

```python
def consolidate(cool_after_days: int | None=None) -> dict[str, Any]
```

Consolidate older episodes into digests (``POST /v1/memory/consolidate``).

``cool_after_days`` overrides the server's default age threshold in days when given. Needs
the ``memory`` key scope.

#### `OliviaDbClient.export_subject`

```python
def export_subject(entity: str) -> dict[str, Any]
```

Export every episode and fact stored for ``entity`` (``POST /v1/admin/subjects/export``).

Requires the ``admin`` key scope; raises `ForbiddenError` (403) without it.

#### `OliviaDbClient.erase_subject`

```python
def erase_subject(entity: str, request_state: str | None=None) -> dict[str, Any]
```

First call: {"input_required": {...confirmation URL...}, "request_state": ...};
after the confirmation, call again with request_state.

#### `OliviaDbClient.layout_get`

```python
def layout_get(layout_id: str) -> dict[str, Any]
```

The numbered fields of a registered writer layout (read scope).

#### `OliviaDbClient.admin_layouts`

```python
def admin_layouts(layout_id: str | None=None) -> dict[str, Any]
```

List registered layouts, or retrieve one and its sources by id (admin).

#### `OliviaDbClient.agg_erase_subject`

```python
def agg_erase_subject(aggregate: str, subject: str) -> dict[str, Any]
```

Irreversibly erase an aggregate subject (admin).

#### `OliviaDbClient.admin_report`

```python
def admin_report(which: str) -> dict[str, Any]
```

The operator report (stats or check; admin).

#### `OliviaDbClient.add_alias`

```python
def add_alias(entity: str, alias: str) -> dict[str, Any]
```

Make ``alias`` another name of ``entity`` (``POST /v1/admin/memory/aliases``, admin; the
entity is created when new). An alias that already names another entity is refused (409).

#### `OliviaDbClient.remove_alias`

```python
def remove_alias(entity: str, alias: str) -> dict[str, Any]
```

Take ``alias`` off ``entity`` again (admin): matching never joins it to that entity again,
facts already written under it stay with the entity, and the entity's own name is refused.

#### `OliviaDbClient.memory_index_purge`

```python
def memory_index_purge() -> dict[str, Any]
```

Compact deleted recall-index entries out of the live files (admin).

#### `OliviaDbClient.path`

```python
def path(p: str) -> dict[str, Any]
```

A path of the path language (ENTITY=Ann, CUSTDB/CUST=C001?as_of=...).

#### `OliviaDbClient.catalog`

```python
def catalog() -> dict[str, Any]
```

Return the server's data catalog (``GET /v1/data/catalog``): collections and node types
readable by this key.

#### `OliviaDbClient.data_recall`

```python
def data_recall(query: str, budget: int=1000, collection: str | None=None) -> dict[str, Any]
```

Recall ranked snippets from layer-1 data within a token ``budget`` (default ``1000``;
``POST /v1/data/recall``). ``collection`` restricts the search to one collection when set.

#### `OliviaDbClient.state_put`

```python
def state_put(namespace: list[str], key: str, value: Any, ttl_ms: int | None=None, expected_version: int | None=None, index: Any=None, vector: list[float] | None=None, visibility: str | None=None, expected_revision: int | str | None=None) -> dict[str, Any]
```

Write a document; returns {"revision", "version"} (the document's counter, under its new
name and the deprecated one). ``expected_revision=0``: only if absent. ``expected_version`` is
the deprecated name of ``expected_revision``; giving both is an error.

#### `OliviaDbClient.state_put_many`

```python
def state_put_many(namespace: list[str], items: list[dict[str, Any]], visibility: str | None=None) -> list[dict[str, Any]]
```

Write up to 1000 documents of one namespace in one transaction: all are stored or none
(a server of 0.6.4 or later; an earlier one answers 422 ``unknown argument``). Each item is
``{"key": ..., "value": ..., "ttl_ms": ..., "index": ..., "vector": ...}``; an item without a
``key`` is appended under a fresh increasing key, as `state_append` does. Returns
``[{"key", "version"}, ...]`` in the order given.

#### `OliviaDbClient.state_update`

```python
def state_update(namespace: list[str], key: str, ops: list[dict[str, Any]], create: bool=True, visibility: str | None=None) -> dict[str, Any]
```

Change one document atomically (an optimistic transaction on the server).

ops: {"op": "inc", "path": "/n", "by": 1}, {"op": "set", "path": .., "value": ..},
{"op": "remove", "path": ..}, {"op": "merge", "value": {..}}. Returns {"value", "version",
"attempts", "pessimistic"}.

#### `OliviaDbClient.state_append`

```python
def state_append(namespace: list[str], value: Any, ttl_ms: int | None=None) -> dict[str, Any]
```

Add a document under a fresh increasing key; returns {"key", "version"}.

#### `OliviaDbClient.state_get`

```python
def state_get(namespace: list[str], key: str) -> dict[str, Any] | None
```

Read one agent-state document at ``(namespace, key)`` (``POST /v1/state/get``).

Returns the document dictionary, or ``None`` when no document exists (404). Other HTTP
errors are raised as `OliviaDbError`.


```pycon
>>> import os
>>> with OliviaDbClient(os.environ["OLIVIADB_SERVER_URL"], api_key=os.environ["OLIVIADB_API_KEY"]) as c:
...     _ = c.state_put(["doctest", "client"], "k1", {"n": 1})
...     doc = c.state_get(["doctest", "client"], "k1")
...     _ = c.state_delete(["doctest", "client"], "k1")
...     doc["value"]["n"]
1
```

#### `OliviaDbClient.state_get_many`

```python
def state_get_many(namespace: list[str], keys: list[str]) -> list[dict[str, Any] | None]
```

The documents at ``keys`` of one namespace, one entry per key in the order given (``None``
where there is none): one request per 100 keys (``POST /v1/state/get_many``, 0.6.0 and later;
the server refuses 0 and more than 100 keys per request, so the client splits). A server
without the route (404 or 405: the route itself never answers 404) is read key by key, and
the refusal is paid once per client.

#### `OliviaDbClient.state_delete`

```python
def state_delete(namespace: list[str], key: str | None=None, prefix: bool=False, visibility: str | None=None) -> int
```

Delete one document (``key``), or with ``prefix`` every document under the namespace path;
returns how many were deleted. ``visibility`` (``"private"`` or ``"tenant"``) says which of
your two documents of one key to delete; without it the private one goes first. A server
before 0.7.1 refuses it with a 422 and deletes nothing.

#### `OliviaDbClient.state_clear`

```python
def state_clear(namespace: list[str]) -> int
```

Delete every document of this namespace and of no other: ``state_delete(..., prefix=True)``
also deletes the namespaces below it (a store whose root is nested in this one). One request
and all or nothing on a server that takes ``all`` (0.6.4 and later); returns how many were
deleted. A server that refuses the argument (422, ``unknown argument``) gets one request per
document instead, which is not atomic.

#### `OliviaDbClient.state_list`

```python
def state_list(namespace: list[str], after: str | None=None, limit: int=100, reverse: bool=False) -> list[dict[str, Any]]
```

One page of a namespace's documents in key order (``reverse``: newest keys first).
``after`` is the ``next`` of the previous page (`state_list_page`) or a key.
To read a whole namespace use `iter_state_list`.


```pycon
>>> import os
>>> with OliviaDbClient(os.environ["OLIVIADB_SERVER_URL"], api_key=os.environ["OLIVIADB_API_KEY"]) as c:
...     _ = c.state_put(["doctest", "list"], "a", {"v": 1})
...     items = c.state_list(["doctest", "list"])
...     _ = c.state_delete(["doctest", "list"], "a")
...     any(item["key"] == "a" for item in items)
True
```

#### `OliviaDbClient.state_list_page`

```python
def state_list_page(namespace: list[str], after: str | None=None, limit: int=100, reverse: bool=False) -> dict[str, Any]
```

``{"items": [...], "next": cursor | None}``: pass ``next`` as ``after`` for the next page.

#### `OliviaDbClient.iter_state_list`

```python
def iter_state_list(namespace: list[str], reverse: bool=False, page: int=1000) -> Iterator[dict[str, Any]]
```

Every document of a namespace, ``page`` at a time (1 to 1000), following the server's
cursors: each document that stays in place while others write is yielded once.

#### `OliviaDbClient.state_namespaces`

```python
def state_namespaces(prefix: list[str] | None=None, suffix: list[str] | None=None, max_depth: int | None=None, limit: int=100, offset: int=0, after: str | None=None) -> list[list[str]]
```

One page of namespaces (``offset`` at most 10,000; deeper with ``after``, the ``next`` of
`state_namespaces_page`). To read them all use `iter_state_namespaces`.

#### `OliviaDbClient.state_namespaces_page`

```python
def state_namespaces_page(prefix: list[str] | None=None, suffix: list[str] | None=None, max_depth: int | None=None, limit: int=100, offset: int=0, after: str | None=None) -> dict[str, Any]
```

``{"namespaces": [...], "next": cursor | None}``.

#### `OliviaDbClient.iter_state_namespaces`

```python
def iter_state_namespaces(prefix: list[str] | None=None, suffix: list[str] | None=None, max_depth: int | None=None, page: int=1000) -> Iterator[list[str]]
```

Every namespace under ``prefix`` (sorted), following the server's cursors.

#### `OliviaDbClient.state_search`

```python
def state_search(namespace_prefix: list[str], query: str | None=None, vector: list[float] | None=None, filter: dict[str, Any] | None=None, limit: int=10, offset: int=0, semantic: bool | None=None, after: str | None=None, min_score: float | None=None, only_matches: bool | None=None, lexical: bool | None=None) -> list[dict[str, Any]]
```

semantic=True ranks a text query by the server embedder's cosine only; ``lexical=True`` by
the BM25 of its words only (statistics over all of the caller's state, not over
``namespace_prefix``: a score changes when other namespaces grow, so tune ``min_score`` with
that in mind; 0.6.0 and later). ``only_matches``
leaves out documents that do not match the query (a text query: share no word with it;
``semantic`` or a vector: a cosine that is not positive); ``min_score`` leaves out
documents scoring below it (scale: about 0.01 to 0.05 for a text query, the cosine with
``semantic`` or a vector). One page; all hits: `iter_state_search`.

#### `OliviaDbClient.state_search_page`

```python
def state_search_page(namespace_prefix: list[str], query: str | None=None, vector: list[float] | None=None, filter: dict[str, Any] | None=None, limit: int=10, offset: int=0, semantic: bool | None=None, after: str | None=None, min_score: float | None=None, only_matches: bool | None=None, lexical: bool | None=None) -> dict[str, Any]
```

``{"items": [...], "next": cursor | None}``.

#### `OliviaDbClient.iter_state_search`

```python
def iter_state_search(namespace_prefix: list[str], query: str | None=None, vector: list[float] | None=None, filter: dict[str, Any] | None=None, semantic: bool | None=None, page: int=1000, min_score: float | None=None, only_matches: bool | None=None, lexical: bool | None=None) -> Iterator[dict[str, Any]]
```

Every hit of a search, in its order, following the server's cursors.

#### `OliviaDbClient.watch`

```python
def watch(entities: list[str] | None=None, paths: list[str] | None=None) -> str
```

Create a watch on memory entities or layer-1 paths; returns its id.

#### `OliviaDbClient.watch_read`

```python
def watch_read(watch_id: str) -> dict[str, Any]
```

Poll pending events of a watch created with `watch` (``GET /v1/watches/{id}``).

Raises `NotFoundError` (404) when ``watch_id`` is unknown or expired.

#### `OliviaDbClient.change_stream`

```python
def change_stream(paths: list[str], start: str='now', wait: float=STARTED_WAIT) -> ChangeEvents
```

The change stream under ``paths`` as server-sent events (``GET /v1/changes``), opened now:
it returns when the server has fixed the stream's start (its ``started`` event), so a write
made after this returns is on the stream; ``start_position`` is that start. A server older
than 0.6 sends no such event and nothing until the first change: after ``wait`` seconds the
stream is returned with ``start_position`` ``None`` (``start_confirmed`` false) and a write made
right after may fall before the start.


```pycon
>>> import os
>>> with OliviaDbClient(os.environ["OLIVIADB_SERVER_URL"], api_key=os.environ["OLIVIADB_API_KEY"]) as c:
...     with c.change_stream(["Shelf/*"]) as stream:
...         stream.start_confirmed
True
```

#### `OliviaDbClient.events`

```python
def events(watch_id: str, last_event_id: str | None=None) -> Generator[Event, None, None]
```

Server-sent events of a watch, as they come (a blocking generator: ``close()`` it to
end the stream). It waits for the next event without a time limit and does not connect
again after a dropped connection, which raises a retryable ``UnavailableError``: call
``events`` again with ``last_event_id`` set to the id of the last event you handled. The
iteration ends by itself only when the server no longer has the watch.

## Module `oliviadb.aio`

asyncio forms of the typed ``Db`` (OliviaDB/oliviadb#105, #104).

``AsyncDb(db)`` wraps a ``Db`` (HTTP or native) so that an ``async`` application does not block
its event loop: each request runs on a worker thread (``asyncio.to_thread``) of the default
executor, and the client under it, which is thread-safe, carries many of them at once. A listing
is read as ``async for node in adb.list_all(path)`` (one page per hop to a thread, not one per
node), a change stream as ``async for change in adb.watch_stream(path)``.

Retry safety is the client's, unchanged: a read is sent again after a lost answer, a write that
was sent and got no answer raises ``OutcomeUnknownError`` and is never sent again. Cancelling the
task that awaits a request (``asyncio.timeout``, ``Task.cancel``) abandons the wait, not the
request: it still runs to its end on its thread, so a cancelled write may have been applied;
read before you write it again. Apply a deadline to a write with the client's own
(``NativeClient.timeout``), which cancels the request on the server as far as it can.

**Typed requests without a thread (OliviaDB/oliviadb#105).** Over an asyncio native client
(``AsyncDb.native(client)``, or ``AsyncDb(client)``) every typed method (``get``, ``list``,
``insert``, ``update``, ``put``, ``delete``, ``lookup``, ``search``, ``get_many``, ``count``, ``sum``, ``min``, ``max``,
``insert_many``, ``list_include``, ``txn``, ``list_all``, ``watch_stream``...) is a coroutine on the
event loop: the typed ``Db`` methods are written once as generators of requests (``dsl._Req``), a
blocking connection answers them on the calling thread and ``AsyncDb`` awaits them on the asyncio
client, so the two cannot differ in what they send, **no thread of any executor is used**, and
cancelling the task cancels the request on the server (``asyncio.CancelledError`` sends CANCEL).
Over a ``Db`` that is not built on an asyncio client (HTTP, the blocking native client) the
transport is blocking, and each call runs on a worker thread (``asyncio.to_thread``) of the default
executor (``min(32, cpu + 4)`` of them): the retry notes below then apply, and a cancelled task only
abandons the wait.

A transaction is ``async with adb.txn() as t``: the operations ``t`` collects are in memory and
do not block, the commit at the end of the block is awaited. Read inside it with
``await t.get_async(p)`` and ``await t.update_checked_async(p, f)`` (over an asyncio client; ``t.get``
and ``t.update_checked`` block the loop), or use ``await adb.run_txn(f)``, where ``f`` is an ``async
def`` taking the transaction (run again on a 412) or a plain function (run on a thread).

### `oliviadb.aio.AsyncWatchStream`

```python
class AsyncWatchStream(Generic[_T])
```

A change stream of `AsyncDb.watch_stream` or `AsyncDb.watch_started`: ``async for
change in stream``; ``await stream.aclose()`` ends it, and so does leaving ``async with``. It behaves
as `oliviadb.dsl.WatchStream` (flow control, ``position``, resumption, ``PositionExpired``).

#### `AsyncWatchStream.start_confirmed`

```python
start_confirmed: bool  # property
```

``True`` when the server confirmed the stream's start position before returning.

#### `AsyncWatchStream.position`

```python
position: str | None  # property
```

The position after the last change taken (before the first, the start).

#### `AsyncWatchStream.aclose`

```python
async def aclose() -> None
```

Close the underlying stream and release its connection or worker thread.

### `oliviadb.aio.AsyncDb`

```python
class AsyncDb
```

The ``Db`` for ``async`` code; see the module's text. Create it over a ``Db`` (or give it a
client: ``AsyncDb(OliviaDbClient(...))``, ``AsyncDb.native(async_client)``).

.. deprecated:: 0.7.1
    API 1 is deprecated (keeps working through 0.7); use your classes as the model
    (``oliviadb.model.AsyncEntityDb``) or generate with ``oliviadb codegen --api 2``
    (``oliviadb.v2.AsyncDb``).


```pycon
>>> import asyncio, os
>>> from oliviadb import OliviaDbClient
>>> from oliviadb.dsl import Path
>>> async def _demo():
...     with OliviaDbClient(os.environ["OLIVIADB_SERVER_URL"], api_key=os.environ["OLIVIADB_API_KEY"]) as c:
...         adb = AsyncDb(c)
...         page = await adb.list_untyped(Path("Shelf"), limit=1)
...         return isinstance(page.nodes, list)
>>> asyncio.run(_demo())
True
```

#### `AsyncDb.native`

```python
@classmethod
def native(client: AsyncNativeClient | ReconnectingAsyncNativeClient) -> AsyncDb
```

A typed database over an asyncio native client (create it inside the running loop).

#### `AsyncDb.get`

```python
async def get(p: Gettable[M], **kw: Any) -> M
```

Read one typed node (or its subtree with ``tree=True``); async equivalent of `Db.get`.

Raises `NotFoundError` (404) when the node does not exist and
`ForbiddenError` (403) when the access profile refuses the path.

#### `AsyncDb.get_versioned`

```python
async def get_versioned(p: Gettable[M], **kw: Any) -> tuple[M, int]
```

Read one typed node and its commit version as ``(node, version)``; async equivalent of
`Db.get_versioned`.

#### `AsyncDb.get_many`

```python
async def get_many(paths: Iterable[Gettable[M]], *, tree: bool=False, each: int | None=None, as_of: AsOf | None=None) -> Batch[M]
```

Read several typed paths in one batch; async equivalent of `Db.get_many`.

#### `AsyncDb.get_cuts`

```python
async def get_cuts(p: Any, **kw: Any) -> Any
```

Read a subtree and report any truncated child lists; async equivalent of `Db.get_cuts`.

#### `AsyncDb.list`

```python
async def list(c: Listable[M, Any], **kw: Any) -> Page[M]
```

Read one page of a typed listing; async equivalent of `Db.list`.

Pass ``after=page.next`` to read subsequent pages, or use `list_all` to stream every
node. Calling ``page.following()`` on a page read over an asyncio client raises
``RuntimeError``.

#### `AsyncDb.list_include`

```python
async def list_include(c: Listable[M, Any], field: Callable[[M], Ref[T]], of: Callable[[Ref[T]], Gettable[T]], **kw: Any) -> Included[M, T]
```

List nodes and batch-fetch the targets referenced by ``field``; async equivalent of
`Db.list_include`.

#### `AsyncDb.lookup`

```python
async def lookup(k: Unique[R] | Many[R]) -> LookupHit[R] | _List[LookupHit[R]] | None
```

Look up a secondary index key; async equivalent of `Db.lookup`.

Returns ``LookupHit | None`` for a unique index and a list of hits for a non-unique index.

#### `AsyncDb.count`

```python
async def count(c: Listable[M, Any], **kw: Any) -> int
```

Count nodes in a listing; async equivalent of `Db.count`.

#### `AsyncDb.group_by`

```python
async def group_by(c: Listable[M, Any], fields: Field[M, Any] | str | Sequence[Field[M, Any] | str], *, sum: SumField[M, Any] | None=None, where: Any=None, limit: int | None=None, as_of: AsOf | None=None, after: KeyBound=None, to: KeyBound=None, prefix: KeyBound=None, snapshot: Snapshot | None=None) -> _List[Group]
```

``Db.group_by`` as a coroutine.

#### `AsyncDb.sum`

```python
async def sum(c: Listable[M, Any], field: SumField[M, T], *, where: Any=None, limit: int | None=None, as_of: AsOf | None=None, after: KeyBound=None, to: KeyBound=None, prefix: KeyBound=None, snapshot: Snapshot | None=None) -> T | None
```

Sum ``field`` over matching nodes; async equivalent of `Db.sum`. Returns ``None``
when no nodes match.

#### `AsyncDb.min`

```python
async def min(c: Listable[M, Any], field: Field[M, T], *, where: Any=None, limit: int | None=None, as_of: AsOf | None=None, after: KeyBound=None, to: KeyBound=None, prefix: KeyBound=None, snapshot: Snapshot | None=None) -> T | None
```

Minimum of ``field`` over matching nodes; async equivalent of `Db.min`. Returns
``None`` when no nodes match.

#### `AsyncDb.max`

```python
async def max(c: Listable[M, Any], field: Field[M, T], *, where: Any=None, limit: int | None=None, as_of: AsOf | None=None, after: KeyBound=None, to: KeyBound=None, prefix: KeyBound=None, snapshot: Snapshot | None=None) -> T | None
```

Maximum of ``field`` over matching nodes; async equivalent of `Db.max`. Returns
``None`` when no nodes match.

#### `AsyncDb.lookup_page`

```python
async def lookup_page(k: Many[R], *, from_: Any=None, to: KeyBound=None, prefix: str | None=None, after: KeyBound=None, limit: int | None=None) -> Page[LookupHit[R]]
```

Read one page of hits from a non-unique secondary index; async equivalent of
`Db.lookup_page`.

#### `AsyncDb.lookup_count`

```python
async def lookup_count(k: Many[R], *, from_: Any=None, to: KeyBound=None, prefix: str | None=None, limit: int | None=None) -> int
```

Count hits of a non-unique secondary index query; async equivalent of
`Db.lookup_count`.

#### `AsyncDb.search`

```python
async def search(s: Searchable[H], text: str, *, budget: int | None=None, limit: int | None=None) -> _List[Scored[H]]
```

Full-text search an aggregate; async equivalent of `Db.search`.

#### `AsyncDb.get_untyped`

```python
async def get_untyped(p: Path, *, tree: bool=False, as_of: AsOf | None=None) -> Node
```

Read one raw `Node` without a generated model; async equivalent of
`Db.get_untyped`.

#### `AsyncDb.list_untyped`

```python
async def list_untyped(p: Path, *, after: KeyBound=None, limit: int | None=None, as_of: AsOf | None=None) -> Page[Node]
```

List raw `Node` records without a generated model; async equivalent of
`Db.list_untyped`.

#### `AsyncDb.list_all`

```python
def list_all(c: Listable[M, Any], *, after: KeyBound=None, to: KeyBound=None, prefix: KeyBound=None, limit: int | None=None, as_of: AsOf | None=None, snapshot: bool | Snapshot=True, order: Order | None=None, from_: Any=None, where: Any=None) -> AsyncWalk[M]
```

``async for node in adb.list_all(path)``; ``one_state`` as ``Db.list_all``.

#### `AsyncDb.watch_started`

```python
async def watch_started(*paths: Watchable[_T], from_: str='now', buffer: int=DEFAULT_CHANGE_CREDIT, poll: float=dsl.DEFAULT_POLL) -> AsyncWatchStream[_T]
```

``stream = await adb.watch_started(path)``: ``Db.watch_started`` as a coroutine. It returns
when the server has fixed the stream's start (a write made after it returns is on the stream);
``stream.start_position`` is that position, ``None`` against a server older than 0.6 over the
native protocol (OliviaDB/oliviadb#379). ``async for change in stream``; ``await
stream.aclose()`` ends it, and so does leaving ``async with await adb.watch_started(path) as
stream:``. Over the asyncio native client the stream holds no thread.

#### `AsyncDb.watch_stream`

```python
async def watch_stream(*paths: Watchable[_T], from_: str='now', buffer: int=DEFAULT_CHANGE_CREDIT, poll: float=dsl.DEFAULT_POLL) -> AsyncIterator[Change[_T]]
```

``async for change in adb.watch_stream(path)``: `watch_started` as an async
generator; leaving the loop ends the stream.

#### `AsyncDb.insert`

```python
async def insert(c: Insertable[M, N], new: N, *, position: Position | None=None, idempotency_key: str | None=None, txn_id: str | None=None) -> Written
```

Insert a new node under collection ``c``; async equivalent of `Db.insert`.

Raises `DuplicateKeyError` (409) when the key already exists.

#### `AsyncDb.insert_many`

```python
async def insert_many(c: Any, items: Iterable[Any], *, chunk: int=100, concurrency: int=1) -> InsertedMany
```

``Db.insert_many`` as a coroutine: over an asyncio client the chunks are tasks on the
loop (up to ``concurrency`` in flight, no thread); the rules are the blocking method's.

#### `AsyncDb.put`

```python
async def put(c: Puttable[M, N], new: N, *, idempotency_key: str | None=None, txn_id: str | None=None) -> Written
```

Insert or replace a node under collection ``c``; async equivalent of `Db.put`.

#### `AsyncDb.update`

```python
async def update(p: Updatable[M, P], patch: P, *, where: Any=None, after: Any=None, if_version: Any=None, scope: str | None=None, returning: Any=None, require: Sequence[DeclaredCondition] | None=None, idempotency_key: str | None=None, txn_id: str | None=None) -> Written
```

As ``Db.update``.

#### `AsyncDb.delete`

```python
async def delete(p: Deletable[M], *, if_exists: bool=False, where: Any=None, if_version: Any=None, scope: str | None=None, require: Sequence[DeclaredCondition] | None=None, idempotency_key: str | None=None, txn_id: str | None=None) -> Written
```

Delete the node at ``p`` (and its children); async equivalent of `Db.delete`.

Raises `NotFoundError` (404) unless ``if_exists=True``, and
`PreconditionFailedError` (412) when ``where`` or ``if_version`` does not hold.

#### `AsyncDb.run_txn`

```python
async def run_txn(f: Callable[[Txn], Any], *, retries: int | None=None, idempotency_key: str | None=None) -> Written
```

``f``'s operations as one transaction, run again on a 412 (at most ``retries`` times,
default ``dsl.TXN_RETRIES``, read at each call, like ``Db.run_txn``). ``f`` is an ``async
def`` taking the transaction (it may ``await t.get_async(..)``), or a plain function, which
runs on a thread. ``f`` **may run more than once** (``t.attempt`` is the number of the run,
from 1): keep side effects out of it. A plain function that returns a coroutine (a lambda
calling an ``async def``) is refused with ``TypeError`` before anything is sent: it used to
commit a transaction without operations (OliviaDB/oliviadb#347); pass the ``async def``
itself.

#### `AsyncDb.txn_result`

```python
async def txn_result(key: str) -> Written | None
```

As ``Db.txn_result``.

#### `AsyncDb.outcome`

```python
async def outcome(txn_id: str) -> Any
```

``Db.outcome``, awaited.

#### `AsyncDb.txn`

```python
async def txn(*, idempotency_key: str | None=None, txn_id: str | None=None) -> AsyncIterator[Txn]
```

``async with adb.txn() as t``: operations collected in memory, committed (awaited) at the
end of the block, none when it raises. ``idempotency_key``: as ``Db.txn``.

## Module `oliviadb.constraints`

The limits of a schema's types as ``typing.Annotated`` metadata (OliviaDB/oliviadb#120).

Generated ``New`` classes annotate a field with them: ``name: Annotated[str, MaxLen(20)]`` for a
``string(20)``, ``Ge``/``Le`` for the range of an integer, ``MinLen``/``MaxLen`` for ``bytes(n)``,
``Digits(p, s)`` for ``decimal(p,s)``. With ``annotated-types`` installed (pydantic depends on it)
``MaxLen``, ``MinLen``, ``Ge`` and ``Le`` *are* its classes, so ``pydantic.TypeAdapter`` and
``pydantic.dataclasses`` enforce them; without it they are plain frozen dataclasses with the same
attributes and nothing enforces them but the client's own check of a write, which is exact
(``string(n)`` counts UTF-8 bytes, ``MaxLen`` counts characters, which are never more: a string
``MaxLen`` refuses, the server refuses too). ``Digits`` has the attributes ``max_digits`` and
``decimal_places`` of pydantic's ``Field``.

### `oliviadb.constraints.Digits`

```python
class Digits
```

A ``decimal(p,s)``: at most ``max_digits`` digits, ``decimal_places`` of them after the point.


```pycon
>>> d = Digits(max_digits=12, decimal_places=2)
>>> (d.max_digits, d.decimal_places)
(12, 2)
```

## Module `oliviadb.dsl`

Typed models and queries: the runtime of the package ``oliviadb codegen --lang python``
generates (``sdk-dsl.md`` of the specification). Generated code holds the schema's models (frozen
dataclasses), keys, paths, patches and new-node types, and tables that describe them; every
request is made here, over HTTP (``OliviaDbClient``) or the native protocol (``NativeClient`` of
``oliviadb.native``).

    db = bank.Db(OliviaDbClient(url, api_key=key))
    c = db.get(Customer.key("42"), tree=True)
    with db.txn() as t:
        t.update(Customer.key("42").account("1001"), Account.Patch(add_balance=-amount))
        t.update(Customer.key("42").account("1002"), Account.Patch(add_balance=amount))

A read's answer is decoded into the model from the node form the network API documents
(``docs/network-api.md``, "Native aggregates"): over HTTP its JSON, over the native protocol the
rows given in that form by the row reader (``Rows.to_json``). A node written with another layout of
its type than the one the generated code was made for (an older version of the schema) is read by
field number from that layout's fields (the connection's type descriptors, or ``GET
/v1/layouts/{id}`` over HTTP), fields it lacks with their declared defaults; a field whose type
conflicts is ``SchemaMismatchError`` naming it, never decoded by guess. A field the model
requires and the answer lacks, or shows masked where it is not text (a number, decimal or date
shows as ``****``), is a ``DecodeError`` naming it, never a default. A masked text field is text like
any other (the answer has no marker for it, for example ``********lace``), so the client cannot tell
it: generate the code with the profile of the key that reads.

A node read without a tree has empty child lists and ``is_tree`` false; a tree read fills them and
sets ``is_tree`` (an empty list after a node read is not data: check ``is_tree``). A tree read that
cut a listing (``each``, or the 1000 nodes of a tree) leaves ``is_tree`` false too: its lists hold
only what was read; ``get_cuts`` returns the cut listings and where each goes on.

Grants are classes: a generated path derives from ``Gettable``, ``Treeable``, ``Updatable``,
``Deletable`` (a node) or ``Listable``, ``Insertable`` (a collection) only when the profile it
was generated for grants the operation, so that a type checker (mypy) rejects an operation the
profile does not grant.

### `oliviadb.dsl.DecodeError`

```python
class DecodeError(OliviaDbError)
```

An answer the generated code cannot read as its model (a field missing or of another type).
A client-side error (status 0) under ``OliviaDbError``, as the other SDKs' (OliviaDB/oliviadb#262).

### `oliviadb.dsl.SchemaMismatchError`

```python
class SchemaMismatchError(OliviaDbError)
```

A node written with a layout that conflicts with the generated code's on a field (another
type under the same number), or whose fields the connection does not know. A client-side error
(status 0) under ``OliviaDbError`` (OliviaDB/oliviadb#262).

### `oliviadb.dsl.Ref`

```python
class Ref(Generic[T_co])
```

A reference field (``ref T``): the target's levels below where the reference starts, as the
network API shows them. An optional reference that is not set is ``None`` (the server writes
null); a required one is never empty (the server refuses ``""``). An empty text is still
read, and ``key_parts`` is ``()`` for it.

#### `Ref.to`

```python
@classmethod
def to(target: NodePath[Any]) -> Ref[Any]
```

The reference to the node a typed path names: the key part of each of its levels, as
the server writes them, so a key with a space, ``,`` or ``/`` needs no encoding by the
caller and the reference equals the one read back (OliviaDB/oliviadb#344). Its ``key()``
is that path.

#### `Ref.key`

```python
def key() -> K
```

The typed key of the target (``MerchantKey``, the typed path ``Merchant.key("M1")``):
what ``db.get`` takes. Only a type with no parent and no twins has one (mypy refuses
``key()`` on any other ``Ref``; at run time it raises ``ValueError``): use ``key_parts``
there (OliviaDB/oliviadb#344).

#### `Ref.key_parts`

```python
key_parts: tuple[str, ...]  # property
```

The key parts of the target, decoded, in order across the levels (the text holds them
percent-encoded): ``Ref.to(path of "S 1").key_parts == ("S 1",)``.

### `oliviadb.dsl.key_text`

```python
def key_text(v: Any) -> str
```

A key part's text in a path (before percent-encoding).

### `oliviadb.dsl.c_str`

```python
def c_str(v: Any) -> str | None
```

``string(n)``, ``text`` (and a masked value).

### `oliviadb.dsl.c_int`

```python
def c_int(v: Any) -> int | None
```

Every integer type.

### `oliviadb.dsl.c_float`

```python
def c_float(v: Any) -> float | None
```

Decode a JSON integer or float as ``float``; returns ``None`` for booleans or other types.


```pycon
>>> c_float(3.5)
3.5
>>> c_float(True) is None
True
```

### `oliviadb.dsl.c_bool`

```python
def c_bool(v: Any) -> bool | None
```

Decode a JSON boolean; returns ``None`` for non-boolean values.


```pycon
>>> c_bool(True)
True
```

### `oliviadb.dsl.c_dec`

```python
def c_dec(v: Any) -> Decimal | None
```

``decimal(p,s)``: exact, from the text the network API writes.

### `oliviadb.dsl.c_date`

```python
def c_date(v: Any) -> _dt.date | None
```

``date``: ``YYYY-MM-DD``.

### `oliviadb.dsl.c_ts`

```python
def c_ts(v: Any) -> _dt.datetime | None
```

``timestamp``: an aware datetime in UTC.

### `oliviadb.dsl.c_bytes`

```python
def c_bytes(v: Any) -> bytes | None
```

``bytes(n)``: from hexadecimal.

### `oliviadb.dsl.c_ref`

```python
def c_ref(v: Any) -> Ref[Any] | None
```

Decode a JSON reference string into a `Ref`; returns ``None`` if ``v`` is not a string.


```pycon
>>> c_ref("Customer/C1").text
'Customer/C1'
```

### `oliviadb.dsl.c_ref_keyed`

```python
def c_ref_keyed(key_of: Callable[[Ref[Any]], Any]) -> Conv
```

A reference whose ``key()`` is ``key_of(ref)``: the generated code's for a target with a
typed key (OliviaDB/oliviadb#344).

### `oliviadb.dsl.c_enum`

```python
def c_enum() -> Conv
```

An ``enum.Enum`` whose values are the members' names in the schema.

### `oliviadb.dsl.Field`

```python
class Field(Generic[M, T])
```

A field of the model ``M``, of the value type ``T``, that has an order: ``db.min(c, field)``
and ``db.max(c, field)`` take it (``db.max(Note.all(), Note.Fields.amount)``). The generated code
has one per field the profile shows as stored (``Note.Fields``); a masked or hidden field has
none, and nor has a field without an order (bool, enum, bytes, reference): native-protocol.md
4.7. An integer or decimal field is a ``SumField``, which ``sum`` also takes.

### `oliviadb.dsl.SumField`

```python
class SumField(Field[M, T])
```

An integer or decimal field: ``sum`` gives an ``int`` or an exact ``Decimal``.

### `oliviadb.dsl.F`

```python
class F
```

A field of a model, under the language's name in the table that holds it.

### `oliviadb.dsl.ModelType`

```python
class ModelType(Generic[M])
```

A node type as generated code describes it.

### `oliviadb.dsl.enc`

```python
def enc(s: str) -> str
```

Percent-encoding of a path level or a query value (``spec/path-keys.md``).

### `oliviadb.dsl.Path`

```python
class Path
```

A path of the network API, built level by level; key parts are percent-encoded and joined by
``,``, a twin's ordinal follows ``~`` (``spec/path-keys.md``).


```pycon
>>> str(Path.root("Customer").key("C1").child("Account").key("A1"))
'Customer/C1/Account/A1'
```

#### `Path.root`

```python
@staticmethod
def root(aggregate: str) -> Path
```

Start a path at the root aggregate type ``aggregate`` (percent-encoded).

#### `Path.from_text`

```python
@staticmethod
def from_text(text: str) -> Path
```

A path as the server names it (the ``path`` of a node read, or of a write's answer).

#### `Path.require_type`

```python
def require_type(type_path: str, node: bool) -> Path
```

This path, when it names ``type_path`` (``Customer/Account``): a node of it, or with ``node``
false a listing. Levels alternate a type name and a key. Text read from a refusal (``existing``),
a lookup hit or a request body must not become a typed path of another type
(OliviaDB/oliviadb#343, #356): ``RequestRefusedError``.

#### `Path.key`

```python
def key(*parts: Any) -> Path
```

A node's level: its key parts (each a value of the key part's type).

#### `Path.ordinal`

```python
def ordinal(ord: str) -> Path
```

A twin by its ordinal, on the level just given (or alone for a type without a key).

#### `Path.child`

```python
def child(type_: str) -> Path
```

Append a child node type segment ``type_`` (percent-encoded).

#### `Path.level`

```python
def level(encoded: str) -> Path
```

A level given as its encoded text.

### `oliviadb.dsl.Twin`

```python
class Twin
```

How a path names a twin: by its ordinal (``ord``, stable).

``at`` (the n-th with that key now) is deprecated since 0.7.1: it names another node after a
concurrent insert or delete.

#### `Twin.suffix`

```python
def suffix() -> str
```

Encode this twin selector as a path suffix (``~<ord>`` or deprecated ``@<at>``).

Raises ``ValueError`` when neither ``ord`` nor ``at`` is set.


```pycon
>>> Twin(ord="02").suffix()
'~02'
```

### `oliviadb.dsl.NodePath`

```python
class NodePath(Generic[M])
```

A path to one node of a type. The path must name that type (``ValueError`` otherwise).

### `oliviadb.dsl.CollPath`

```python
class CollPath(Generic[M, N])
```

The nodes of one type under one parent (or an aggregate's roots); ``N`` is what an insert
takes.

### `oliviadb.dsl.Gettable`

```python
class Gettable(NodePath[M])
```

A node path whose access profile grants ``get``.

### `oliviadb.dsl.Treeable`

```python
class Treeable(Gettable[M])
```

A node path whose access profile grants reading its subtree (``tree=True``).

### `oliviadb.dsl.Deletable`

```python
class Deletable(NodePath[M])
```

A node path whose access profile grants ``delete``.

### `oliviadb.dsl.Updatable`

```python
class Updatable(NodePath[M], Generic[M, P])
```

A node path whose access profile grants ``update`` with patch type ``P``.

### `oliviadb.dsl.Listable`

```python
class Listable(CollPath[M, N])
```

A collection path whose access profile grants ``list``.

### `oliviadb.dsl.Filterable`

```python
class Filterable(Listable[M, N], Generic[M, N, W])
```

A listing the profile grants and shows at least one stored field of: ``W`` is the type of
the ``where`` conditions of ``list`` and ``count`` (the fields the profile shows).

### `oliviadb.dsl.Insertable`

```python
class Insertable(CollPath[M, N])
```

A collection path whose access profile grants ``insert`` of ``N``.

### `oliviadb.dsl.Pattern`

```python
class Pattern
```

A path with ``*`` for the key of one or more levels (``Customer.any().accounts().any()``):
the nodes a watch matches. A base of the generated pattern classes. It is **not** a node path:
``get``, ``update`` and ``delete`` do not take one (a type checker refuses it; at run time
they raise ``TypeError``), and the key ``"*"`` of a typed path is never turned into a wildcard
or the other way round (OliviaDB/oliviadb#311, #345).

### `oliviadb.dsl.Watchable`

```python
class Watchable(Generic[C])
```

A path whose changes the profile lets watch (a base of the generated path classes, per
``watch`` grant); ``C`` the union of the models its changes decode into.

#### `Watchable.watch_types`

```python
def watch_types() -> Mapping[str, Any]
```

The types a change may be of, by type name: a ``ModelType``, or for API 2 the read of a node.

### `oliviadb.dsl.Change`

```python
class Change(Generic[C])
```

One record of the change stream (``docs/network-api.md``, "Change stream"): the node before
and after, each as its model.

#### `Change.outcome`

```python
outcome: Outcome  # property
```

What happened to the node, in the words of a write's result (``sdk-dsl.md`` 3.10).

#### `Change.node_key`

```python
def node_key(key: builtins.type[K]) -> K
```

The changed node's typed key, ``key`` a generated key class of API 2 (``sdk-dsl.md`` 3.10).

### `oliviadb.dsl.change_of`

```python
def change_of(v: Json, types: Mapping[str, Any], layouts: Layouts | None=None) -> Change[Any]
```

A change record in the HTTP JSON form: each side decoded as a node of the record's type, key
and layout (the layout of the version shown last). ``types`` holds a ``ModelType`` by type name,
or the read of API 2 (a function of the node).

### `oliviadb.dsl.Changes`

```python
class Changes(Generic[C])
```

A batch of the change stream and the position after it.

### `oliviadb.dsl.WatchStream`

```python
class WatchStream(Generic[C])
```

A change stream (`Db.watch_stream`, `Db.watch_started`; ``v2.Db.changes``), the same
over HTTP and the native protocol (spec ``sdk-dsl.md`` 8): iterate it for the changes, ``close()``
(or leave the ``with``) ends it and frees what the server holds for it.

The program's pace is the flow control: at most ``buffer`` records are held, a slow loop slows the
stream and nothing is dropped. ``position`` is where to open it again (``from_``). It resumes by
itself from there after a pause longer than the server waits, a lost connection or a busy or
stopping server; ``PositionExpired`` says the changes after the position are gone. ``start_position``
is the position it starts after, fixed before the call that opened it returned
(OliviaDB/oliviadb#379), so a write made after the call is on the stream; ``None``
(``start_confirmed`` false) against a server older than 0.6 over the native protocol.

#### `WatchStream.start_confirmed`

```python
start_confirmed: bool  # property
```

Whether the server acknowledged the start (``start_position`` is not ``None``).

#### `WatchStream.position`

```python
position: str | None  # property
```

The position after the last change taken (before the first, the start).

#### `WatchStream.close`

```python
def close() -> None
```

Ends the stream; a ``next()`` waiting in another thread ends. Safe to call twice.

### `oliviadb.dsl.Patch`

```python
class Patch
```

What an update changes: fields set, numbers added (the network API's relative update).
Generated per node type and profile (``Account.Patch(status=..., add_balance=...)``).

A field that is not given is ``UNSET`` and left out. ``None`` clears an optional field; for a
required field it is refused (``ValueError`` naming the field: leave it out to leave it alone); a patch in which
nothing is given is refused (``ValueError``) when it is used, never sent as an empty update.

### `oliviadb.dsl.as_of_text`

```python
def as_of_text(as_of: AsOf) -> str
```

The ``as_of`` text of a request: a version in digits, a time as RFC 3339 in UTC (a time of day
with no zone is refused: the server could not tell which instant it is, as for a timestamp field).

### `oliviadb.dsl.ItemOutcome`

```python
class ItemOutcome
```

What happened to one node of ``Db.insert_many``: ``inserted``; or ``error`` (its chunk
failed: nothing of the chunk was applied unless it is ``OutcomeUnknownError``); or not
``sent`` (an earlier chunk failed and the insert was ordered).

### `oliviadb.dsl.InsertedMany`

```python
class InsertedMany
```

Result of `Db.insert_many` or `AsyncDb.insert_many`: one `ItemOutcome` per
input item, in input order.


```pycon
>>> res = InsertedMany([ItemOutcome(True, True, None), ItemOutcome(False, True, ValueError("dup"))])
>>> (res.inserted, res.all_inserted)
(1, False)
```

#### `InsertedMany.inserted`

```python
inserted: int  # property
```

Number of items successfully inserted.

#### `InsertedMany.all_inserted`

```python
all_inserted: bool  # property
```

``True`` when every item in the batch was inserted without error.

### `oliviadb.dsl.Returning`

```python
class Returning(Generic[M])
```

The answer of one operation of a transaction, to be read from the transaction's `Written`
after the commit: ``w.get(handle)`` (``Txn.update(..., returning=True)`` gives the handle).

### `oliviadb.dsl.WriteOp`

```python
class WriteOp(str, enum.Enum)
```

What an operation of a write did, as the server answers it in ``results[].op`` (spec
native-protocol.md 4.11). A ``str``, so ``w.op == "insert"`` still holds; an op this client does not
know stays a plain string in ``Written.ops``.

### `oliviadb.dsl.Written`

```python
class Written
```

A write's answer.

#### `Written.twin_id`

```python
def twin_id() -> Twin | None
```

The stable identity of the twin this write inserted (a node of a child without a unique
key): give it to the path (``note(id)``) or as ``position=("before", id)``. ``None`` when the
answer names no twin (OliviaDB/oliviadb#352).

#### `Written.get`

```python
def get(h: Returning[M]) -> M
```

The model an operation answered, read after the commit: the node as ``returning`` showed it
(``Txn.update(..., returning=True)``), typed as the generated class. ``returning`` with field
names answers those fields only: the model then cannot be built and this raises
`DecodeError` naming what is missing (OliviaDB/oliviadb#320).

#### `Written.op`

```python
op: WriteOp | str | None  # property
```

What the one operation of this write did (``ops[0]``); ``None`` when it had several.

### `oliviadb.dsl.check_idempotency_key`

```python
def check_idempotency_key(key: str | None) -> str | None
```

An idempotency key of a transaction: 1 to 255 characters (``network-api.md``, ``POST /v1/txn``);
anything else is refused before a request is made.

### `oliviadb.dsl.DeclaredCondition`

```python
class DeclaredCondition(enum.Enum)
```

The base of the generated condition types (``Account.Condition``): the conditions a node type
declares in the schema (``condition NAME``, spec ``schema.md`` 4.21). Ask for them with ``require=``;
``Account.Condition.of(e)`` says which one a refusal is about.

#### `DeclaredCondition.node_type`

```python
@classmethod
def node_type() -> str
```

The type path of the node type that declares them.

#### `DeclaredCondition.of`

```python
@classmethod
def of(e: OliviaDbError) -> _Cond | None
```

The condition of this type that ``e`` refused (412 ``condition-failed``, ``declared``); None
for another refusal, a condition of another node type, or a name this code does not know.

### `oliviadb.dsl.Page`

```python
class Page(Generic[T])
```

One page of a listing; give ``next`` as ``after=Page.next_of(page)`` for the next one.

#### `Page.following`

```python
def following() -> Page[T] | None
```

The page after this one: the same listing after ``next``, at this page's version, so the
pages are one snapshot (the profile must allow ``as_of``); None after the last. A page built
by hand cannot continue: ``ValueError``. ``db.next(page)`` is the same.

### `oliviadb.dsl.Included`

```python
class Included(Generic[M, T])
```

A page with the targets of a reference field, read at the page's version
(``Db.list_include``).

#### `Included.get`

```python
def get(ref: Ref[T]) -> T | None
```

The target a reference names; None for an unset reference or one that failed.

### `oliviadb.dsl.BatchItem`

```python
class BatchItem(Generic[T])
```

One path of a ``get_many``: the node, or the error of that path's own read.

### `oliviadb.dsl.Batch`

```python
class Batch(Generic[T])
```

The answer of ``Db.get_many``: one item per path asked, in that order, all read at
``version``.

#### `Batch.found`

```python
def found() -> list[T]
```

The nodes that were read, in order; the paths that failed are left out.

### `oliviadb.dsl.Walk`

```python
class Walk(Generic[T])
```

The iteration of ``list_all``: an iterator of the nodes. ``one_state`` says, at any point and
after the end, whether everything read so far came from one state (OliviaDB/oliviadb#324).

### `oliviadb.dsl.Unique`

```python
class Unique(Generic[R])
```

A lookup through a ``unique`` index: the node found (with its path), or None.

### `oliviadb.dsl.Many`

```python
class Many(Generic[R])
```

A lookup through an index that is not unique: every node found.

### `oliviadb.dsl.Group`

```python
class Group
```

One group of ``Db.group_by``: the values of the grouped fields, the number of nodes and, when
asked, the exact sum of a field over them.

### `oliviadb.dsl.year`

```python
def year(f: Field[Any, Any]) -> str
```

The key ``year(field)`` of ``Db.group_by``: the field's value cut to the first day of its year, as a date.


```pycon
>>> f = Field("posted", c_ts)
>>> (year(f), month(f), day(f))
('year(posted)', 'month(posted)', 'day(posted)')
```

### `oliviadb.dsl.month`

```python
def month(f: Field[Any, Any]) -> str
```

The key ``month(field)`` of ``Db.group_by``.

### `oliviadb.dsl.day`

```python
def day(f: Field[Any, Any]) -> str
```

The key ``day(field)`` of ``Db.group_by``.

### `oliviadb.dsl.LookupHit`

```python
class LookupHit(Generic[R])
```

One node found through an index.

### `oliviadb.dsl.Searchable`

```python
class Searchable(Generic[H])
```

An aggregate that may be searched; ``H`` the union of its hits' models.

### `oliviadb.dsl.Scored`

```python
class Scored(Generic[H])
```

A ranked search result.

### `oliviadb.dsl.Node`

```python
class Node
```

A node of any type (``get_untyped``, ``list_untyped``).

#### `Node.from_json`

```python
@staticmethod
def from_json(v: Json) -> Node
```

Build an untyped `Node` from a decoded JSON node object returned by the server.


```pycon
>>> data = {"type": "Shelf", "path": "Shelf/S1", "key": {"id": "S1"}, "fields": {"label": "A"}, "layout": "L1"}
>>> n = Node.from_json(data)
>>> (n.type, n.path, n.fields["label"])
('Shelf', 'Shelf/S1', 'A')
```

### `oliviadb.dsl.Db`

```python
class Db
```

A typed database over HTTP (``OliviaDbClient``) or the native protocol (``NativeClient``).

.. deprecated:: 0.7.1
    API 1 is deprecated (keeps working through 0.7); use your classes as the model
    (``oliviadb.model.EntityDb``) or generate with ``oliviadb codegen --api 2``
    (``oliviadb.v2.Db``).

Thread-safe: create one per process over a shared client and use it from every thread. The
``Txn`` that ``txn``'s function receives collects one transaction on the calling thread and is
sent when the function returns: use it only inside that function. Its lifecycle is its
client's.

#### `Db.get`

```python
def get(p: Gettable[M], *, tree: bool=False, each: int | None=None, as_of: AsOf | None=None) -> M
```

Read a node (``tree``: with its subtree, ``as_of``: at a version).

#### `Db.get_versioned`

```python
def get_versioned(p: Gettable[M], *, tree: bool=False, each: int | None=None, as_of: AsOf | None=None) -> tuple[M, int]
```

The model and the version it was read at.

#### `Db.get_many`

```python
def get_many(paths: Iterable[Gettable[M]], *, tree: bool=False, each: int | None=None, as_of: AsOf | None=None) -> Batch[M]
```

Several nodes in one request and one snapshot (``POST /v1/aggregates:batchGet``):
one item per path in the order given, so a node the profile does not grant or that is not
there fails alone (``item.error``, ``item.node`` is None). At most 100 paths (10 with
``tree``). Every path must be of one model type.

#### `Db.get_cuts`

```python
def get_cuts(p: Treeable[M], *, each: int | None=None, as_of: AsOf | None=None) -> tuple[M, int, list[Cut]]
```

A tree read with the listings it cut: ``each`` cuts a listing with more than ``each``
children, and a tree is cut at 1000 nodes. Continue a cut listing with
``list(path, after=cut.next, as_of=version)``.

#### `Db.list`

```python
def list(c: Listable[M, Any], *, after: KeyBound=None, to: KeyBound=None, prefix: KeyBound=None, limit: int | None=None, as_of: AsOf | None=None, where: Any=None, order: Order | None=None, from_: Any=None, snapshot: Snapshot | None=None) -> Page[M]
```

A page of a listing; ``after``/``to``/``prefix``: a key's first parts (a value or a
list) or a page's ``next``. ``where``: conditions on fields the profile shows
(``{"pinned": True}``, ``{"amount": {"ge": Decimal("1")}}``); ``limit`` is then the most
**matches** of a page, which may hold fewer, even none, and still have a ``next``
(``native-protocol.md`` 4.6), so a loop of your own stops on ``page.next is None``, never
on an empty ``page.nodes`` (``list_all`` and ``list_pages`` do that for you).
``count``/``sum``/``min``/``max`` read the whole listing;
their ``limit`` is only the size of the pages they read. ``Page.following()`` reads the next
page at this page's version when the profile allows ``as_of``, and without it (the data as
they change) when it does not (OliviaDB/oliviadb#252).

``order="desc"`` lists in reverse key order, so the newest of a listing keyed by a counter or a
time comes first (``db.list(Posting.of(account), order="desc", limit=20)``); ``after`` and
``next`` continue in that direction. ``from_`` starts the listing at these first key parts
(inclusive): the lower end of a descending listing. A server lists ``list.desc`` and
``list.from`` in ``GET /v1/capabilities``; an older one refuses the parameter
(OliviaDB/oliviadb#324).

#### `Db.next`

```python
def next(page: Page[M]) -> Page[M] | None
```

The page after ``page`` (``Page.following``): the same listing after its ``next``, read at
the page's version; None after the last page (OliviaDB/oliviadb#104).

#### `Db.count`

```python
def count(c: Listable[M, Any], *, where: Any=None, limit: int | None=None, as_of: AsOf | None=None, after: KeyBound=None, to: KeyBound=None, prefix: KeyBound=None, snapshot: Snapshot | None=None) -> int
```

How many nodes of a listing the profile shows (matching ``where``): the counts of
the pages of ``limit`` nodes examined, read at one version. ``to`` and ``prefix`` bound the
listing as in ``list`` (OliviaDB/oliviadb#114).

#### `Db.sum`

```python
def sum(c: Listable[M, Any], field: SumField[M, T], *, where: Any=None, limit: int | None=None, as_of: AsOf | None=None, after: KeyBound=None, to: KeyBound=None, prefix: KeyBound=None, snapshot: Snapshot | None=None) -> T | None
```

The exact sum of an integer (``int``) or decimal (``Decimal``) field over a listing,
``None`` for no value (an empty range, nothing matching): the sum of the pages' sums, each
``limit`` nodes examined, read at one version (``native-protocol.md`` 4.7). A total that
does not fit is an error (422 ``aggregate overflow``), never a wrapped number.

#### `Db.group_by`

```python
def group_by(c: Listable[M, Any], fields: Field[M, Any] | str | Sequence[Field[M, Any] | str], *, sum: SumField[M, Any] | None=None, where: Any=None, limit: int | None=None, as_of: AsOf | None=None, after: KeyBound=None, to: KeyBound=None, prefix: KeyBound=None, snapshot: Snapshot | None=None) -> _List[Group]
```

The counts (and, with ``sum``, the exact sums) of a listing per distinct value of one to four
fields, in one read instead of a ``count`` and a ``sum`` per value (OliviaDB/oliviadb#324)::

    for g in db.group_by(Posting.of(account), "kind", sum=Posting.Fields.amount,
                         where={"posted": {"ge": start, "lt": end}}):
        print(g.key\["kind"], g.count, g.sum)

(An enum field such as ``kind`` is not in ``Fields``: name it as a string, as above.)

The listing is read in pages of ``limit`` nodes examined, at one version, and the groups of the
pages are merged, so a group is never cut at a page. The groups come in the order of the
values; ``Group.key`` maps each field name to its value (a ``Field`` decodes it as the model
does, a name gives the JSON value); ``Group.sum`` is None without ``sum`` or when no node of
the group has a value (``native-protocol.md`` 4.7).

#### `Db.min`

```python
def min(c: Listable[M, Any], field: Field[M, T], *, where: Any=None, limit: int | None=None, as_of: AsOf | None=None, after: KeyBound=None, to: KeyBound=None, prefix: KeyBound=None, snapshot: Snapshot | None=None) -> T | None
```

The least value of a field over a listing, ``None`` for no value (see ``sum``).

#### `Db.max`

```python
def max(c: Listable[M, Any], field: Field[M, T], *, where: Any=None, limit: int | None=None, as_of: AsOf | None=None, after: KeyBound=None, to: KeyBound=None, prefix: KeyBound=None, snapshot: Snapshot | None=None) -> T | None
```

The greatest value of a field over a listing, ``None`` for no value (see ``sum``).

#### `Db.list_pages`

```python
def list_pages(c: Listable[M, Any], *, after: KeyBound=None, to: KeyBound=None, prefix: KeyBound=None, limit: int | None=None, as_of: AsOf | None=None, where: Mapping[str, Any] | None=None, resume: str | None=None, snapshot: bool | Snapshot=True, order: Order | None=None, from_: Any=None) -> Iterator[Page[M]]
```

The pages of a listing one after another, as one snapshot when the profile allows ``as_of``
(see ``list_all``). With
``where`` each page examines ``limit`` nodes and holds the matches among them.

A backfill that must survive a crash (OliviaDB/oliviadb#118) walks ``snapshot=False``:
no ``as_of`` is pinned (the profile need not allow it) and a cursor is a key position, so
nodes written meanwhile that sort after it are read and the ones the loop itself updates are
not read again. Each page's ``next`` is the checkpoint: when the page's nodes have been
processed, store ``str(page.next)``; after a crash start again with ``resume=stored`` and
the walk goes on after the last processed page. A crash between processing a page and
storing its ``next`` repeats that page: make the work of a page idempotent::

    for page in db.list_pages(Account.all(), limit=100, snapshot=False, resume=load_checkpoint()):
        for account in page.nodes:
            backfill(account)
        if page.next is not None:
            store_checkpoint(str(page.next))

#### `Db.list_include`

```python
def list_include(c: Listable[M, Any], field: Callable[[M], Ref[T]], of: Callable[[Ref[T]], Gettable[T]], *, after: KeyBound=None, to: KeyBound=None, prefix: KeyBound=None, limit: int | None=None, as_of: AsOf | None=None) -> Included[M, T]
```

A page of a listing and the nodes a reference field of the listed nodes names
(OliviaDB/oliviadb#116): one listing and one ``get_many`` of the distinct targets at the
listing's version (at most 100 to a batch), not a ``get`` per node:
``db.list_include(Account.all(), lambda a: a.customer, Customer.of)``. ``of`` is the
generated ``of`` of the target type, a path with ``get`` only where the profile grants a
read. A target that cannot be read (not granted, gone) is in ``failed`` and does not fail
the page.

#### `Db.list_all`

```python
def list_all(c: Listable[M, Any], *, after: KeyBound=None, to: KeyBound=None, prefix: KeyBound=None, limit: int | None=None, as_of: AsOf | None=None, snapshot: bool | Snapshot=True, order: Order | None=None, from_: Any=None) -> Walk[M]
```

Every node of a listing, page after page, as one snapshot: the first page's version is
the ``as_of`` of the others (a listing given ``as_of`` keeps it). A profile that does not say
``as_of allowed`` answers 403 for it: the pages after the first are then read without
``as_of``, over the data as they change (``snapshot=False`` does that from the start, with
no request wasted; OliviaDB/oliviadb#252). A ``next`` that does not
advance raises instead of looping. ``limit`` is the page size. It also continues a listing a
tree read cut: ``list_all(path, after=cut.next, as_of=version)``. From asyncio:
``oliviadb.aio.AsyncDb.list_all`` (``async for``).

#### `Db.lookup_page`

```python
def lookup_page(k: Many[R], *, from_: Any=None, to: KeyBound=None, prefix: str | None=None, after: KeyBound=None, limit: int | None=None) -> Page[LookupHit[R]]
```

A page of a range of an index (``native-protocol.md`` 4.4): the entries whose first
parts equal ``k``'s, then (``from_``, ``to``: the parts that follow, both ends included, a value
or a list) or (``prefix``: the next part, an ascending string, starts with it); ``next`` continues.

#### `Db.lookup_count`

```python
def lookup_count(k: Many[R], *, from_: Any=None, to: KeyBound=None, prefix: str | None=None, limit: int | None=None) -> int
```

The entries of an index range the profile shows, as the sum of pages of ``limit`` entries examined.

#### `Db.lookup`

```python
def lookup(k: Unique[R] | Many[R]) -> LookupHit[R] | _List[LookupHit[R]] | None
```

The nodes an index finds: a unique index's hit (its path, record and root) or None,
another's hits.

#### `Db.search`

```python
def search(s: Searchable[H], text: str, *, budget: int | None=None, limit: int | None=None) -> _List[Scored[H]]
```

Ranked text search over an aggregate.

#### `Db.insert`

```python
def insert(c: Insertable[M, N], new: N, *, position: Position | None=None, idempotency_key: str | None=None, txn_id: str | None=None) -> Written
```

``idempotency_key`` (here and in ``put``, ``update`` and ``delete``; as in ``txn``): a repeat of the
write under the key answers the stored result (``Written.replayed``) and writes nothing, and a
request that got no answer is sent again under it (OliviaDB/oliviadb#322). ``txn_id`` (also on
those three): the write's transaction handle (`oliviadb.new_txn_id`), stored before the call
so that `outcome` can be asked after a crash; without one the client makes it.

#### `Db.insert_many`

```python
def insert_many(c: Insertable[M, N], items: Iterable[N], *, chunk: int=100, concurrency: int=1) -> InsertedMany
```

Insert many nodes: cut into chunks (default 100, at most 1000), each chunk one
transaction (``POST /v1/txn``), all or none, so a failed chunk fails its nodes together. Under the
default ``txn scope aggregate`` a transaction may write one aggregate record only: a chunk
that holds several roots is refused (403, nothing applied) and is then sent again as one
transaction for each run of nodes of the same root (so give the nodes grouped by root, a root
with its children, to fill the transactions; the later chunks are cut that way at once). A
chunk must fit the profile's bound on a transaction (``txn scope ... max N records``): a larger one
is refused (413 ``txn-too-large``, nothing applied) and is sent again in halves, down to one
node (one that is too large alone fails); ``chunk`` set to the bound avoids the refusals.
Returns the outcome of every node, in the order given. By default the chunks go one after
another and the first failed chunk stops the rest (``ItemOutcome.sent`` is false for the
nodes not sent); with ``concurrency`` > 1 up to that many chunks are in flight, every chunk
is attempted, and the nodes are inserted in no fixed order. A write that was sent and got
no answer is not sent again: its chunk fails with ``OutcomeUnknownError``, read before you
write again. A busy server (429, 503) is waited for by the client's own retry rules;
nothing else is retried here, so a bulk load slows itself by lowering ``concurrency``.

#### `Db.put`

```python
def put(c: Puttable[M, N], new: N, *, idempotency_key: str | None=None, txn_id: str | None=None) -> Written
```

An update of the node when it exists and an insert when it does not, in one transaction
(``POST /v1/txn``, op ``put``): ``Written.op`` says which. Only on a type whose profile
grants both; the node is named by the key in ``new``. A write that was sent and got no
answer is not sent again (``OutcomeUnknownError``): read the node before writing again.

#### `Db.update`

```python
def update(p: Updatable[M, P], patch: P, *, where: Any=None, after: Any=None, if_version: Any=None, scope: str | None=None, returning: Any=None, require: Sequence[DeclaredCondition] | None=None, idempotency_key: str | None=None, txn_id: str | None=None) -> Written
```

Change fields of a node. Conditions are stated in the write, in the same transaction and with no
read before it (a server of 0.6.0 or later; the profile must grant a ``get`` of the node):
``where`` (a ``Named`` or a mapping, or a list of up to 16: the node as it is), ``after`` (the same,
as the update leaves it), ``if_version`` (the node has not changed since that version; ``scope="aggregate"``
also nothing below it) and ``returning`` (``True`` or field names: their values after the update are
in ``Written.values``). A refusal is a ``ConditionFailedError`` or a ``StaleRecordError``
(``native-protocol.md`` 4.11). ``require`` asks for conditions the schema declares on the node's type
(``Account.Condition.OPEN``).

#### `Db.delete`

```python
def delete(p: Deletable[M], *, if_exists: bool=False, where: Any=None, if_version: Any=None, scope: str | None=None, require: Sequence[DeclaredCondition] | None=None, idempotency_key: str | None=None, txn_id: str | None=None) -> Written
```

``if_exists``: a missing node deletes nothing instead of answering 404 (in a transaction).
``where``, ``if_version`` and ``scope`` as for ``update`` (a delete has no ``after``).

#### `Db.watch`

```python
def watch(*paths: Watchable[C], from_: str='now', limit: int | None=None) -> Changes[C]
```

One batch of the change stream under the paths (``GET /v1/changes``, HTTP): the changes
after ``from_`` (``start``, ``now`` or a record's position) up to ``limit``, and the
position after them. The native protocol streams changes instead: ``watch_stream``.

#### `Db.watch_stream`

```python
def watch_stream(*paths: Watchable[C], from_: str='now', buffer: int=DEFAULT_CHANGE_CREDIT, poll: float=DEFAULT_POLL) -> WatchStream[C]
```

The changes under the paths as they come, over either protocol: a `WatchStream`,
opened now. ``for change in db.watch_stream(path)``; leave the loop and ``close()`` it (or use
``with``). ``buffer`` is the most changes held for the loop (the credit over the native
protocol, the batch size over HTTP); ``poll`` is the wait after an empty batch over HTTP.

#### `Db.watch_started`

```python
def watch_started(*paths: Watchable[C], from_: str='now', wait: float | None=None, buffer: int=DEFAULT_CHANGE_CREDIT, poll: float=DEFAULT_POLL) -> WatchStream[C]
```

`watch_stream` under its older name. ``wait`` is not used since 0.7: over HTTP the
start is the position of the first answer, which every server gives.

#### `Db.get_untyped`

```python
def get_untyped(p: Path, *, tree: bool=False, as_of: AsOf | None=None) -> Node
```

A node of any type, by an untyped path.

#### `Db.list_untyped`

```python
def list_untyped(p: Path, *, after: KeyBound=None, limit: int | None=None, as_of: AsOf | None=None) -> Page[Node]
```

A page of a listing, by an untyped path.

#### `Db.txn_result`

```python
def txn_result(key: str) -> Written | None
```

The stored result of the transaction sent under ``key``, without writing (spec
``schema.md`` 6.4): None when no request with the key has committed, so sending it is safe;
``ConflictError`` (409 ``in-progress``, retryable) while one is running. Ask before building
a transaction from data you read. Needs a server of 0.7 or later: an older one is
``NotSupportedError``.

#### `Db.outcome`

```python
def outcome(txn_id: str) -> Json
```

What became of the write with this transaction handle (`oliviadb.OliviaDbClient.outcome`).

#### `Db.txn`

```python
def txn(*, idempotency_key: str | None=None, txn_id: str | None=None) -> Iterator[Txn]
```

Operations as one transaction, all or none: the block collects them (reads in it are
sent at once), and they are sent as one ``POST /v1/txn`` at its end, none when it raises.
A 412 is raised; ``run_txn`` runs a function again on it.

``idempotency_key`` (1 to 255 characters; the profile must say ``idempotency keep <duration>``)
makes a repeat of the transaction within that time answer the stored result with
``Written.replayed`` true and write nothing; the same key with another request is 409
``idempotency-conflict``. A request that got no answer is sent again under the key
(OliviaDB/oliviadb#322).

#### `Db.run_txn`

```python
def run_txn(f: Callable[[Txn], None], *, retries: int | None=None, idempotency_key: str | None=None) -> Written
```

``f``'s operations as one transaction. A 412 for a version this run read itself
(``t.read``, ``t.update_checked``, or ``t.get`` with the version given to
``unchanged_since``) runs ``f`` again, at most ``retries`` times (default:
``dsl.TXN_RETRIES``, read at each call, 3; ``retries=0`` runs ``f`` once). A stale version
that the caller gave, or that ``f`` read outside ``t``, is raised at once and ``f`` is not
run again: it would be as stale the next time (OliviaDB/oliviadb#351).

``f`` **may run more than once**, each time with a new ``Txn`` (``t.attempt`` is the
number of the run, from 1): it must not do anything that cannot be repeated (send mail,
write a file, count a metric); do those after ``run_txn`` returns. ``t.get`` is a plain
read at the newest version, not part of the transaction: only ``unchanged_since`` or
``update_checked`` make the commit depend on what ``f`` read. ``f`` is a plain function:
a function that returns a coroutine (an ``async def`` called from a lambda) is refused
with ``TypeError`` before anything is sent, instead of committing no operations
(OliviaDB/oliviadb#347); use ``aio.AsyncDb.run_txn`` with an ``async def``.

### `oliviadb.dsl.TxnClosedError`

```python
class TxnClosedError(RuntimeError)
```

An operation was added to a transaction that was sent already: it would never reach the
server, so it is an error (``with db.txn() as t: ...`` and then ``t.insert(...)`` outside the
block).

### `oliviadb.dsl.Txn`

```python
class Txn
```

The operations of one transaction (``Db.txn``, ``Db.run_txn``). It is sealed when it is
sent: a later operation raises `TxnClosedError`.

#### `Txn.get`

```python
def get(p: Gettable[M]) -> tuple[M, int]
```

Read a node now; its version is what ``unchanged_since`` takes. The read is **not part
of the transaction**: it is the newest version at this moment, and the commit does not
depend on it unless the function gives the version to ``unchanged_since`` (or uses
``update_checked``, which does). ``with db.txn()`` never runs the block again.

#### `Txn.read`

```python
def read(p: Gettable[M]) -> tuple[M, int]
```

``get`` whose node is part of the transaction: the commit fails with a 412 when the node
changed after this read (``unchanged_since`` the version returned, spec ``sdk-dsl.md`` 3), and
``run_txn`` then runs the function again. What is under the node is not covered:
``unchanged_since_aggregate`` covers it.

#### `Txn.read_async`

```python
async def read_async(p: Gettable[M]) -> tuple[M, int]
```

``read`` in a transaction run by ``aio.AsyncDb``.

#### `Txn.get_async`

```python
async def get_async(p: Gettable[M]) -> tuple[M, int]
```

``get`` in a transaction run by ``aio.AsyncDb`` (``async with adb.txn()``, or an ``async
def`` given to ``adb.run_txn``): awaited, the loop is not blocked.

#### `Txn.update_checked_async`

```python
async def update_checked_async(p: Gettable[M], f: Callable[[M], M]) -> None
```

``update_checked`` for ``get_async``'s transactions.

#### `Txn.insert`

```python
def insert(c: Insertable[M, N], new: N, *, position: Position | None=None) -> None
```

Queue an insert of ``new`` into collection ``c`` in this transaction.

``position`` orders twins or ordered children when supported by the schema. Raises
`TxnClosedError` if the transaction was already committed or rolled back.

#### `Txn.put`

```python
def put(c: Puttable[M, N], new: N) -> None
```

An update when the node exists, an insert when it does not (``Written.ops[i]`` says which).

#### `Txn.update`

```python
def update(p: Updatable[M, P], patch: P, *, where: Any=None, after: Any=None, if_version: Any=None, scope: str | None=None, returning: Any=None, require: Sequence[DeclaredCondition] | None=None) -> Returning[M]
```

An update; ``where``, ``after``, ``if_version``, ``scope`` and ``returning`` as for ``Db.update``.
The handle it returns is read after the commit: ``w.get(handle)`` is the node as ``returning=True``
showed it, typed (the ``Written`` is ``t.written`` after ``Db.txn``, or what ``run_txn`` returns).

#### `Txn.delete`

```python
def delete(p: Deletable[M], *, if_exists: bool=False, where: Any=None, if_version: Any=None, scope: str | None=None, require: Sequence[DeclaredCondition] | None=None) -> None
```

A delete; ``where``, ``if_version`` and ``scope`` as for ``Db.delete``.

#### `Txn.check`

```python
def check(p: Checkable[M, W], where: W) -> None
```

A precondition on field values: the transaction fails with 412 (and is not run again by
``run_txn``, it would fail again) when a field differs. Unlike ``unchanged_since`` it ignores
changes of other fields. Each field is a value or a `Cmp`.

#### `Txn.update_as`

```python
def update_as(p: Updatable[M, P], patch: P, name: str, field: Field[M, Any] | str, *, where: Any=None, after: Any=None, if_version: Any=None, scope: str | None=None, returning: Any=None, require: Sequence[DeclaredCondition] | None=None) -> Bound
```

An update whose ``add`` of one field is bound to ``name`` (letters, digits, ``_``) for
later operations of this transaction; the new value is ``bound.value_in(answer)``. The
conditions and ``returning`` are as for ``Db.update``.

#### `Txn.insert_bound`

```python
def insert_bound(c: Insertable[M, N], b: Bound, new: N) -> None
```

An insert whose key (one integer or decimal key part) is a value bound by ``update_as``
earlier in this transaction; the new node's own key part is replaced by it.

#### `Txn.unchanged_since`

```python
def unchanged_since(p: NodePath[Any], version: int) -> None
```

The transaction applies only if the node is as it was at ``version`` (412 otherwise).

#### `Txn.unchanged_since_aggregate`

```python
def unchanged_since_aggregate(p: NodePath[Any], version: int) -> None
```

The transaction applies only if the node **and everything under it** is as it was at
``version``: a child added, changed or removed since is a change (412). The server refuses it
under a profile with ``rows`` rules in the aggregate and above 100,000 nodes.

#### `Txn.update_checked`

```python
def update_checked(p: Gettable[M], f: Callable[[M], M]) -> None
```

Read the node, give its model to ``f`` for a changed copy (``dataclasses.replace``), and
write back the fields that changed, on the condition that the node is unchanged since the
read (a 412 makes ``Db.run_txn`` run the transaction again). The path must be one the
profile lets update. An optional field the function sets to ``None`` is cleared; a change
to a key, a path or a child listing, which an update cannot write, raises
``RequestRefusedError`` instead of being dropped (a field the profile does not grant is
refused here too, before anything is sent, by code generated for 0.6; older code
leaves it to the server's 403 at commit).

## Module `oliviadb.embedded`

OliviaDB in this Python process, as SQLite is for relational code: no socket, no container, no server
process, never a network listener (core ``docs/embedded-database.md``).

A database on disk, which stays, in the layout of a server's data directory::

    from oliviadb.embedded import Embedded

    with Embedded.open_at("ledger.db", open("ledger.olv").read()) as db:
        client = db.client("acme", "svc")  # tenant, principal
        client.request("POST", "/v1/aggregates/Account/A1", {"balance": "10.50"})

A temporary database for tests, one tenant per ``fresh_tenant``, removed when it is closed::

    with Embedded(open("ledger.olv").read()) as store:
        client = store.fresh_tenant("svc")        # a tenant no other client sees
        client.load_ndjson(open("seed.ndjson").read())
        db = Db(client)                            # the generated typed code runs unchanged

The engine is the C library ``liboliviadb_embedded_ffi`` (C ABI version 2, header
``oliviadb_embedded.h``), called with ``ctypes``, which releases the global interpreter lock for each call.
It is found at ``OLIVIADB_EMBEDDED_LIB`` (a file), else in ``oliviadb/_native/`` (the wheel of
``oliviadb-embedded`` puts it there), else in ``OLIVIADB_EMBEDDED_TARGET`` (a cargo target directory of the
core: ``release/``). A refusal of a request raises the ``OliviaDbError`` subclass the HTTP client raises; a
failure of the library itself (not found, another ABI version, a refused schema or directory, a closed
database, a forked child) is an `EmbeddedError`, a client-side ``OliviaDbError`` with status 0. There
are no event streams in process (``watch`` raises ``NotImplementedError``); ``GET /v1/changes`` answers one
batch.

A process made by ``fork`` must not use its parent's database: every call raises there. With
``multiprocessing`` use the ``spawn`` start method.

### `oliviadb.embedded.EmbeddedError`

```python
class EmbeddedError(OliviaDbError)
```

A failure of the embedded library itself (not found, another ABI version, a refused schema, a closed
store): a client-side error with status 0. A refusal of a request is the ``OliviaDbError`` subclass the HTTP
client raises.

### `oliviadb.embedded.library_path`

```python
def library_path() -> pathlib.Path
```

The file the library is loaded from: ``OLIVIADB_EMBEDDED_LIB``, else ``oliviadb/_native/``, else
``release/`` of ``OLIVIADB_EMBEDDED_TARGET``. ``EmbeddedError`` when none is there.

### `oliviadb.embedded.available`

```python
def available() -> bool
```

Whether the library can be loaded here (for tests that skip without it).

### `oliviadb.embedded.Embedded`

```python
class Embedded
```

A database: the engine with the schema it was opened with. ``Embedded(schema)`` is a temporary one,
whose files ``close()`` removes; `open_at` is one on disk. ``close()`` (or leaving a ``with``
block) waits for the calls in progress; closing twice does nothing, and a call after close is an
``EmbeddedError``. Thread-safe.

#### `Embedded.open_at`

```python
@classmethod
def open_at(path: str | os.PathLike[str], schema: str, *, mode: str='open_or_create', durability: str='synced') -> Embedded
```

Opens the database in the directory ``path``, the data directory of ``oliviadb-server``.

``mode``: ``"create"`` (the directory is missing or empty), ``"open"`` (an existing database) or
``"open_or_create"``. ``durability``: ``"synced"`` (a commit is on disk before the call returns) or
``"may_lose_data_on_power_failure"`` (no sync: a crash of the system or a power failure can lose
acknowledged writes and can leave a database that does not open). A refusal (another schema, a newer
format, a damaged store, a database in use) is an ``EmbeddedError`` and changes no file.

#### `Embedded.restore_backup`

```python
@staticmethod
def restore_backup(backup: str | os.PathLike[str], path: str | os.PathLike[str]) -> None
```

Makes the new data directory ``path`` from the backup in ``backup``.

#### `Embedded.admin`

```python
def admin() -> Admin
```

The administrator of this database: erasure of a data subject, backup, release of history.
A client of `client` has no such rights.

#### `Embedded.client`

```python
def client(tenant: str, principal: str) -> EmbeddedClient
```

A client of ``tenant`` acting as ``principal`` (a service of the schema's profiles).

#### `Embedded.fresh_tenant`

```python
def fresh_tenant(principal: str) -> EmbeddedClient
```

A client of a tenant no request has used.


```pycon
>>> schema = (
...     'schema demo version 1\n'
...     'aggregate Item { key id: string(16) 1 name: string(40) }\n'
...     'profile app for service "svc" { get Item/{id} insert Item }\n'
... )
>>> with Embedded(schema) as store:
...     c = store.fresh_tenant("svc")
...     _ = c.request("POST", "/v1/aggregates/Item/I1", {"fields": {"name": "Bolt"}})
...     c.request("GET", "/v1/aggregates/Item/I1")["fields"]["name"]
'Bolt'
```

#### `Embedded.close`

```python
def close() -> None
```

Waits for the calls in progress and closes. A database on disk keeps its files; a temporary one
is removed. In a forked child it does nothing: the database is the parent's.

### `oliviadb.embedded.Admin`

```python
class Admin
```

The administrator of an `Embedded` database (``db.admin()``).


```pycon
>>> import tempfile
>>> schema = (
...     'schema demo version 1\n'
...     'aggregate Item { key id: string(16) 1 name: string(40) }\n'
...     'profile app for service "svc" { get Item/{id} insert Item }\n'
... )
>>> with tempfile.TemporaryDirectory() as d, Embedded.open_at(d + "/db", schema) as store:
...     store.admin().backup(d + "/bak")
...     available()
True
```

#### `Admin.client`

```python
def client(tenant: str, principal: str) -> EmbeddedClient
```

A client of ``tenant`` with the admin scope, acting as ``principal``. The erasure of a data
subject is confirmed by a second administrator, as on a server.

#### `Admin.backup`

```python
def backup(path: str | os.PathLike[str]) -> None
```

Copies the open database to the directory ``path``, which must not exist.

#### `Admin.release_history`

```python
def release_history() -> str | None
```

Releases old history now. ``None`` when done, else why nothing may be released yet.

### `oliviadb.embedded.EmbeddedClient`

```python
class EmbeddedClient(OliviaDbClient)
```

A tenant of a database as one principal. It answers the network API's routes as the server does
(status, body, version), so ``Db(client)`` runs the typed code unchanged: it is an ``OliviaDbClient`` whose
requests go to the library in process. Event streams are the only routes that are not there.

#### `EmbeddedClient.exchange`

```python
def exchange(method: str, path: str, body: dict[str, Any] | None=None) -> tuple[int, dict[str, Any]]
```

One request as the answer: the HTTP status (a refusal too) and the parsed JSON body.

#### `EmbeddedClient.load_ndjson`

```python
def load_ndjson(text: str) -> int
```

Loads NDJSON operations (one JSON object per line, as the testkit fixtures); their number.

#### `EmbeddedClient.change_stream`

```python
def change_stream(*a: Any, **k: Any) -> Any
```

Not supported in the embedded engine; always raises ``NotImplementedError``.

## Module `oliviadb.model`

The application's own classes as the model (spec ``sdk-model.md``).

The classes marked with `oliviadb.schema` are what is read, written and returned::

    from oliviadb import OliviaDbClient, schema as olv
    from oliviadb.model import Children, EntityDb, Version

    @olv.aggregate()
    @dataclass
    class Customer:
        id: str = olv.key("string(32)")
        name: str = olv.field("string(80)")
        balance: Decimal = olv.field("decimal(12,2)")

    db = EntityDb.open(client, olv.Schema("shop", 1, Customer))
    customer = db.repository(Customer).get(db.ref(Customer, "C1"))
    customer.name = "Ann B."
    db.save(customer)

### `oliviadb.model.NotLoaded`

```python
class NotLoaded(Exception)
```

A declared field or collection that the read did not give was used.


```pycon
>>> try:
...     raise NotLoaded("children were not fetched")
... except NotLoaded as e:
...     "fetched" in str(e)
True
```

### `oliviadb.model.StaleEntity`

```python
class StaleEntity(Exception)
```

``save``, ``update`` or ``delete`` of an object whose values are not the server's, or that
this ``EntityDb`` never read or inserted.

### `oliviadb.model.ReadAfterWrite`

```python
class ReadAfterWrite(Exception)
```

A read in a transaction after its first queued write.

### `oliviadb.model.DuplicateWrite`

```python
class DuplicateWrite(Exception)
```

A second ``save`` or ``update`` of one node in one run of a transaction.

### `oliviadb.model.ConcurrentUpdate`

```python
class ConcurrentUpdate(StaleRecordError)
```

A node changed under a guard of ``save``, ``update``, ``delete`` or of a read.

### `oliviadb.model.OutcomeUnknown`

```python
class OutcomeUnknown(OutcomeUnknownError)
```

The write was sent and its outcome is not known. ``key`` is the idempotency key to ask
`EntityDb.txn_result` with, ``None`` when the profile keeps no results.

### `oliviadb.model.Refusal`

```python
class Refusal
```

What the application's exception is built from.

### `oliviadb.model.Outcome`

```python
class Outcome(str)
```

What happened to a node (``sdk-dsl.md`` 3.10). Open: a newer server's value keeps its text.

### `oliviadb.model.Children`

```python
class Children(Generic[T])
```

The children of one type that a fetch gave. Iterating one that was not fetched raises
`NotLoaded`; one that the fetch cut goes on with pages at the same version.

### `oliviadb.model.Ref`

```python
class Ref(Generic[T])
```

A stored reference: compares by address and loads nothing by itself; ``get(ref)`` reads it.

### `oliviadb.model.Address`

```python
class Address(Generic[T])
```

The chain of types and keys from the root: ``db.ref(Customer, "C1").child(Order, "o-1")``.

#### `Address.child`

```python
def child(cls: type[C], key: Any) -> Address[C]
```

Address of a child node of class ``cls`` under this parent.

Raises ``TypeError`` if ``cls`` is not a direct child of this address's node type or if
``key`` has the wrong number of parts.

### `oliviadb.model.Receipt`

```python
class Receipt(Generic[T])
```

What a write answers. A receipt of a write in a transaction is filled when it commits.

#### `Receipt.version`

```python
version: Version | None  # property
```

Commit version assigned to the write, or ``None`` if the server did not report one.

Raises `NotLoaded` if read before the enclosing transaction commits.

#### `Receipt.outcome`

```python
outcome: Outcome  # property
```

Server outcome for this write (such as ``inserted``, ``updated``, or ``deleted``).

Raises `NotLoaded` if read before the enclosing transaction commits.

#### `Receipt.replayed`

```python
replayed: bool  # property
```

``True`` when the server replayed a previously committed idempotent write.

Raises `NotLoaded` if read before the enclosing transaction commits.

#### `Receipt.value`

```python
value: T | None  # property
```

The node as the write left it, when the server returned it whole.

### `oliviadb.model.TxnResult`

```python
class TxnResult
```

The stored result of a write made under an idempotency key (5.5): one receipt for each stored
write, in order, each ``replayed``. A transaction's ``unchanged``, ``check`` and ``read`` have none.

### `oliviadb.model.AlreadyCommitted`

```python
class AlreadyCommitted(Exception)
```

``run_txn`` under a key whose result is stored: ``work`` was not run. After a restart this is the
success path, and ``result`` says what was committed.

### `oliviadb.model.Page`

```python
class Page(Generic[T])
```

One page of a listing.

#### `Page.has_more`

```python
has_more: bool  # property
```

``True`` when another page may follow (``cursor is not None``).

### `oliviadb.model.Listing`

```python
class Listing(Generic[T])
```

Entities of one type, read page by page as they are iterated. The options are those of an
``sdk-dsl.md`` 3.2 listing; each returns a new listing.


```pycon
>>> import dataclasses, os
>>> from oliviadb import OliviaDbClient, schema as olv
>>> @olv.aggregate()
... @dataclasses.dataclass
... class Shelf:
...     id: str = olv.key("string(16)")
...     label: str = olv.field(1, "string(40)")
...     count: int = olv.field(2, "int32")
>>> with OliviaDbClient(os.environ["OLIVIADB_SERVER_URL"], api_key=os.environ["OLIVIADB_API_KEY"]) as c:
...     db = EntityDb.open(c, olv.Schema("sdk", 1, Shelf))
...     _ = db.insert(Shelf("doc-list-a", "A", 1))
...     _ = db.insert(Shelf("doc-list-b", "B", 2))
...     page = db.repository(Shelf).list().from_("doc-list-a").to("doc-list-b").descending().limit(10).page()
...     ids = [s.id for s in page.items]
...     _ = db.delete(db.ref(Shelf, "doc-list-a"))
...     _ = db.delete(db.ref(Shelf, "doc-list-b"))
...     (ids, page.has_more)
(['doc-list-b', 'doc-list-a'], False)
```

#### `Listing.from_`

```python
def from_(key: Any) -> Listing[T]
```

Starts at this key, or these leading parts of it (inclusive): the lower end, in either order.

#### `Listing.to`

```python
def to(key: Any) -> Listing[T]
```

Ends at this key, or these leading parts of it (inclusive).

#### `Listing.after`

```python
def after(cursor: Cursor) -> Listing[T]
```

Goes on behind a page's ``cursor``.

#### `Listing.limit`

```python
def limit(n: int) -> Listing[T]
```

The most items of one page.

#### `Listing.descending`

```python
def descending() -> Listing[T]
```

Reverse key order.

#### `Listing.where`

```python
def where(condition: Callable[[T], object]) -> Listing[T]
```

Only the entities the condition on fields holds for.

#### `Listing.as_of`

```python
def as_of(version: Version | datetime.datetime) -> Listing[T]
```

The state at a version or a moment (the profile must say ``as_of allowed``).

#### `Listing.snapshot`

```python
def snapshot(snapshot: Literal['required', 'any']) -> Listing[T]
```

``"required"``: all pages from one state, or the server's refusal (the profile does not say
``as_of allowed``). ``"any"``, the default: such a profile is read over the data as they change.

#### `Listing.page`

```python
def page() -> Page[T]
```

One page.

### `oliviadb.model.Repository`

```python
class Repository(Generic[T])
```

The reads of one class. The application's repository class holds or extends one.


```pycon
>>> import dataclasses, os
>>> from oliviadb import OliviaDbClient, schema as olv
>>> @olv.aggregate()
... @dataclasses.dataclass
... class Shelf:
...     id: str = olv.key("string(16)")
...     label: str = olv.field(1, "string(40)")
...     count: int = olv.field(2, "int32")
>>> with OliviaDbClient(os.environ["OLIVIADB_SERVER_URL"], api_key=os.environ["OLIVIADB_API_KEY"]) as c:
...     db = EntityDb.open(c, olv.Schema("sdk", 1, Shelf))
...     repo = db.repository(Shelf)
...     addr = db.ref(Shelf, "doc-repo-1")
...     _ = db.insert(Shelf("doc-repo-1", "History", 3))
...     found = repo.find(addr)
...     got = repo.get(addr)
...     batch = repo.get_all([addr])
...     _ = db.delete(got)
...     (found is not None, got.label, len(batch))
(True, 'History', 1)
```

#### `Repository.find`

```python
def find(address: Address[T] | Ref[T]) -> T | None
```

Read the node at ``address``, returning ``None`` when absent.

Raises ``TypeError`` if ``address`` belongs to another node type.

#### `Repository.get`

```python
def get(address: Address[T] | Ref[T], fetch: Callable[[T], Sequence[Children[Any]]] | None=None) -> T
```

Read the node at ``address``, optionally fetching declared child collections via ``fetch``.

Raises `NotFoundError` (404) when the node does not exist.

#### `Repository.get_all`

```python
def get_all(addresses: Sequence[Address[T] | Ref[T]]) -> _List[T]
```

Batch-read all ``addresses`` in order (100 paths per request).

Raises `NotFoundError` (404) if any requested node is absent.

#### `Repository.list`

```python
def list(parent: Address[Any] | Any | None=None) -> Listing[T]
```

Start a `Listing` of this repository's nodes (pass ``parent`` for a child type,
or ``None`` for a root aggregate). Raises ``TypeError`` on a parent mismatch.

#### `Repository.find_by`

```python
def find_by(fields: Any, values: Any) -> T | None
```

By a unique index, named by its fields in order, and all its values.

#### `Repository.list_by`

```python
def list_by(fields: Any, values: Any=()) -> Listing[T]
```

By an index that is not unique: equal values for all its parts, or for all but the last.

### `oliviadb.model.EntityDb`

```python
class EntityDb
```

Reads and writes the application's own classes. Thread-safe over one shared client.


```pycon
>>> import dataclasses, os
>>> from oliviadb import OliviaDbClient, schema as olv
>>> @olv.aggregate()
... @dataclasses.dataclass
... class Shelf:
...     id: str = olv.key("string(16)")
...     label: str = olv.field(1, "string(40)")
...     count: int = olv.field(2, "int32")
>>> with OliviaDbClient(os.environ["OLIVIADB_SERVER_URL"], api_key=os.environ["OLIVIADB_API_KEY"]) as c:
...     db = EntityDb.open(c, olv.Schema("sdk", 1, Shelf))
...     addr = db.ref(Shelf, "doc-model-1")
...     _ = db.insert(Shelf("doc-model-1", "Fiction", 1))
...     got = db.repository(Shelf).get(addr)
...     _ = db.delete(got)
...     (got.label, got.count)
('Fiction', 1)
```

#### `EntityDb.open`

```python
@classmethod
def open(client: OliviaDbClient, schema: olv.Schema) -> EntityDb
```

Checks the classes against the deployed schema, the server's capabilities and what the
key's profile reads and writes: a class with a field that the profile neither reads nor
writes, or one that cannot hold the mask the profile shows, is `oliviadb.schema.SchemaError`.

#### `EntityDb.repository`

```python
def repository(cls: type[T]) -> Repository[T]
```

Return a `Repository` for reading and listing nodes of class ``cls``.

#### `EntityDb.ref`

```python
def ref(cls: type[T], key: Any) -> Address[T]
```

Build the `Address` of a root aggregate ``cls`` with ``key`` (a single value or a
tuple for composite keys). Raises ``TypeError`` if ``cls`` is a child type.

#### `EntityDb.change_case`

```python
def change_case(loaded: T, new: T) -> Receipt[T]
```

Changes the case of a stored node; ``loaded`` is stale afterwards, ``new`` is the node.

#### `EntityDb.insert`

```python
def insert(entity: T) -> Receipt[T]
```

Insert a new root aggregate ``entity`` and begin tracking it.

Raises the exception of the class's ``already_exists`` when the key already exists, else
`DuplicateKeyError` (409).

#### `EntityDb.insert_under`

```python
def insert_under(parent: Address[Any] | Any, entity: T) -> Receipt[T]
```

Insert a new child ``entity`` under ``parent`` (an `Address`, `Ref` or
tracked parent entity). A duplicate key raises the exception of the class's ``already_exists``,
else `DuplicateKeyError` (409).

#### `EntityDb.save`

```python
def save(entity: T) -> Receipt[T]
```

Persist modified fields of a mutable tracked ``entity``, guarded by its loaded version.

Raises `StaleEntity` if ``entity`` is untracked or stale, ``TypeError`` if frozen
(use `update`), and `ConcurrentUpdate` if changed on the server.

#### `EntityDb.update`

```python
def update(before: T, after: T) -> Receipt[T]
```

Persist the diff from tracked ``before`` to ``after``, guarded by ``before``'s version.

Marks ``before`` stale and tracks ``after``. Raises `ConcurrentUpdate` on conflict.

#### `EntityDb.save_by_field`

```python
def save_by_field(entity: T) -> Receipt[T]
```

Persist modified fields of mutable tracked ``entity``, guarding only the changed fields
instead of the whole node version. Raises `ConcurrentUpdate` if a changed field moved.

#### `EntityDb.update_by_field`

```python
def update_by_field(before: T, after: T) -> Receipt[T]
```

Persist the diff from tracked ``before`` to ``after``, guarding only the changed fields
instead of the whole node version. Raises `ConcurrentUpdate` if a changed field moved.

#### `EntityDb.delete`

```python
def delete(target: Any) -> Receipt[Any]
```

Delete a node by `Address` (unconditional) or tracked entity (guarded by its
loaded version). Raises `NotFoundError` (404) if absent or `ConcurrentUpdate`
when a tracked entity changed on the server.

#### `EntityDb.transaction`

```python
def transaction(work: Callable[[Tx], R], *, key: str | None=None) -> R
```

Runs ``work`` once and commits it.

#### `EntityDb.run_txn`

```python
def run_txn(work: Callable[[Tx], R], *, key: str | None=None, max_attempts: int=1 + TXN_RETRIES) -> R
```

Runs ``work(tx)`` and commits it, again when a node it read changed. ``work`` may run more
than once: mail and payments that must happen once go after the commit. With a ``key`` of the
application, ``AlreadyCommitted`` says the transaction of this key is done.

#### `EntityDb.txn_result`

```python
def txn_result(key: str) -> TxnResult | None
```

The stored result of the write under this idempotency key; ``None`` when the server keeps
none (never committed, or older than the profile keeps).

### `oliviadb.model.Tx`

```python
class Tx
```

One attempt of a transaction: first read, then write.


```pycon
>>> import dataclasses, os
>>> from oliviadb import OliviaDbClient, schema as olv
>>> @olv.aggregate()
... @dataclasses.dataclass
... class Shelf:
...     id: str = olv.key("string(16)")
...     label: str = olv.field(1, "string(40)")
...     count: int = olv.field(2, "int32")
>>> with OliviaDbClient(os.environ["OLIVIADB_SERVER_URL"], api_key=os.environ["OLIVIADB_API_KEY"]) as c:
...     db = EntityDb.open(c, olv.Schema("sdk", 1, Shelf))
...     addr = db.ref(Shelf, "doc-tx-1")
...     _ = db.insert(Shelf("doc-tx-1", "SciFi", 1))
...     def bump(tx: Tx) -> Receipt[Shelf]:
...         s = tx.get(addr)
...         s.count += 1
...         return tx.save(s)
...     res = db.transaction(bump)
...     after = res.value
...     _ = db.delete(addr)
...     (res.outcome, after.count if after else -1)
('updated', 2)
```

#### `Tx.ref`

```python
def ref(cls: type[T], key: Any) -> Address[T]
```

Build the `Address` of a root aggregate ``cls`` with ``key``.

#### `Tx.find`

```python
def find(address: Address[T] | Ref[T]) -> T | None
```

Read ``address`` inside the transaction and record a read dependency (including absence).

Returns ``None`` if absent. Raises `ReadAfterWrite` if called after a queued write.

#### `Tx.get`

```python
def get(address: Address[T] | Ref[T], fetch: Callable[[T], Sequence[Children[Any]]] | None=None) -> T
```

Read ``address`` inside the transaction and record a read dependency.

With ``fetch``, also loads declared child collections and guards the subtree. Raises
`NotFoundError` (404) if absent or `ReadAfterWrite` after a queued write.

#### `Tx.get_all`

```python
def get_all(addresses: Sequence[Address[T] | Ref[T]]) -> _List[T]
```

Batch-read all ``addresses`` inside the transaction, recording read dependencies.

Raises `NotFoundError` (404) if any node is absent or `ReadAfterWrite` after
a queued write.

#### `Tx.peek`

```python
def peek(address: Address[T] | Ref[T]) -> T
```

Reads at once, like ``get``, and adds no dependency.

#### `Tx.list`

```python
def list(cls: type[T], parent: Address[Any] | Any) -> Listing[T]
```

Start a guarded `Listing` of children ``cls`` under ``parent``; adds a subtree
dependency on ``parent``. Raises `ReadAfterWrite` after a queued write.

#### `Tx.list_unguarded`

```python
def list_unguarded(cls: type[T]) -> Listing[T]
```

Start an unguarded `Listing` of root aggregate ``cls`` (no read dependency is
added on the listing). Raises `ReadAfterWrite` after a queued write.

#### `Tx.find_by_unguarded`

```python
def find_by_unguarded(cls: type[T], fields: Any, values: Any) -> T | None
```

Look up one node by a unique index without adding an index-level dependency (writing the
returned entity still guards that node). Raises `ReadAfterWrite` after a write.

#### `Tx.list_by_unguarded`

```python
def list_by_unguarded(cls: type[T], fields: Any, values: Any=()) -> Listing[T]
```

Start an unguarded `Listing` over a non-unique secondary index. Raises
`ReadAfterWrite` after a queued write.

#### `Tx.insert`

```python
def insert(entity: T) -> Receipt[T]
```

Queue an insert of root aggregate ``entity`` for commit.

The returned `Receipt` is populated when the transaction commits.

#### `Tx.insert_under`

```python
def insert_under(parent: Address[Any] | Any, entity: T) -> Receipt[T]
```

Queue an insert of child ``entity`` under ``parent`` for commit.

#### `Tx.change_case`

```python
def change_case(loaded: T, new: T) -> Receipt[T]
```

Queue a variant case change from tracked ``loaded`` to ``new`` in this transaction.

Raises `StaleEntity` if ``loaded`` was not read by this attempt, or
`DuplicateWrite` if the node was already written in this attempt.

#### `Tx.save`

```python
def save(entity: T) -> Receipt[T]
```

Queue modified fields of mutable ``entity`` read by this attempt.

Raises `StaleEntity` if not read in this attempt, `DuplicateWrite` on a
second write to the same node, or ``TypeError`` if frozen.

#### `Tx.update`

```python
def update(before: T, after: T) -> Receipt[T]
```

Queue the diff from ``before`` (read by this attempt) to ``after``.

#### `Tx.save_by_field`

```python
def save_by_field(entity: T) -> Receipt[T]
```

Queue modified fields of mutable ``entity`` with per-field guards instead of a version
guard.

#### `Tx.update_by_field`

```python
def update_by_field(before: T, after: T) -> Receipt[T]
```

Queue the diff from ``before`` to ``after`` with per-field guards instead of a version
guard.

#### `Tx.delete`

```python
def delete(target: Any) -> Receipt[Any]
```

Queue a delete of ``target`` (an `Address` or an entity read by this attempt).

#### `Tx.increment`

```python
def increment(target: Any, field: Callable[[Any], object], amount: Any) -> Receipt[Any]
```

Queue an atomic server-side addition of ``amount`` to numeric ``field`` (``lambda c: c.n``)
on ``target``.

#### `Tx.set`

```python
def set(target: Any, field: Callable[[Any], object], value: Any) -> Receipt[Any]
```

Queue an atomic server-side assignment of ``field`` (``lambda c: c.name``) to ``value``
on ``target`` (``None`` clears an optional field).

#### `Tx.check`

```python
def check(target: Any, condition: Callable[[Any], object], *, raises: type[Exception] | None=None) -> None
```

Queue a server-side precondition check on ``target``'s fields (``lambda c: c.x >= 0``).

When the check fails at commit time, raises ``raises(Refusal)`` if given, otherwise
`ConditionFailedError` (412).

#### `Tx.require`

```python
def require(target: Any, condition: Callable[[Any], object]) -> None
```

Queue a named schema condition declared with `oliviadb.schema.condition` on
``target`` (``lambda c: c.cond_name``). Raises ``TypeError`` if ``condition`` does not select
a declared condition.

### `oliviadb.model.AsyncListing`

```python
class AsyncListing(Generic[T])
```

Asynchronous builder and iterator for a paged listing; async equivalent of `Listing`.

#### `AsyncListing.from_`

```python
def from_(key: Any) -> AsyncListing[T]
```

Start the listing at ``key`` (inclusive).

#### `AsyncListing.to`

```python
def to(key: Any) -> AsyncListing[T]
```

End the listing at ``key`` (inclusive).

#### `AsyncListing.after`

```python
def after(cursor: Cursor) -> AsyncListing[T]
```

Continue the listing after ``cursor`` from a previous `Page`.

#### `AsyncListing.limit`

```python
def limit(n: int) -> AsyncListing[T]
```

Request at most ``n`` items per page.

#### `AsyncListing.descending`

```python
def descending() -> AsyncListing[T]
```

Return items in descending key order.

#### `AsyncListing.where`

```python
def where(condition: Callable[[T], object]) -> AsyncListing[T]
```

Filter items with a field predicate (``lambda c: c.field == value``).

#### `AsyncListing.as_of`

```python
def as_of(version: Version | datetime.datetime) -> AsyncListing[T]
```

Read as of a specific commit `Version` or aware ``datetime``.

#### `AsyncListing.snapshot`

```python
def snapshot(snapshot: Literal['required', 'any']) -> AsyncListing[T]
```

Control multi-page snapshot pinning: ``"required"`` fails if unpinned, ``"any"`` allows drift.

#### `AsyncListing.page`

```python
async def page() -> Page[T]
```

Fetch one `Page` of matching items.

### `oliviadb.model.AsyncRepository`

```python
class AsyncRepository(Generic[T])
```

Asynchronous read and listing repository for one entity class; async equivalent of
`Repository`.

#### `AsyncRepository.find`

```python
async def find(address: Address[T] | Ref[T]) -> T | None
```

Read ``address`` or return ``None`` if absent; async equivalent of `Repository.find`.

#### `AsyncRepository.get`

```python
async def get(address: Address[T] | Ref[T], fetch: Callable[[T], Sequence[Children[Any]]] | None=None) -> T
```

Read ``address`` (optionally with child collections via ``fetch``); raises
`NotFoundError` (404) if absent.

#### `AsyncRepository.get_all`

```python
async def get_all(addresses: Sequence[Address[T] | Ref[T]]) -> _List[T]
```

Batch-read all ``addresses`` in order; raises `NotFoundError` (404) if any is absent.

#### `AsyncRepository.list`

```python
def list(parent: Address[Any] | Any | None=None) -> AsyncListing[T]
```

Start an `AsyncListing` of this repository's nodes (pass ``parent`` for a child type).

#### `AsyncRepository.find_by`

```python
async def find_by(fields: Any, values: Any) -> T | None
```

Look up one node by a unique index; returns ``None`` if absent.

#### `AsyncRepository.list_by`

```python
def list_by(fields: Any, values: Any=()) -> AsyncListing[T]
```

Start an `AsyncListing` over a non-unique secondary index.

### `oliviadb.model.AsyncTx`

```python
class AsyncTx
```

One attempt of an ``async`` transaction: reads are awaited, writes are queued as ``Tx``
queues them.

#### `AsyncTx.find`

```python
async def find(address: Address[T] | Ref[T]) -> T | None
```

Read ``address`` inside the transaction, recording a dependency; returns ``None`` if absent.

#### `AsyncTx.get`

```python
async def get(address: Address[T] | Ref[T], fetch: Callable[[T], Sequence[Children[Any]]] | None=None) -> T
```

Read ``address`` inside the transaction, recording a dependency; raises `NotFoundError`
if absent.

#### `AsyncTx.get_all`

```python
async def get_all(addresses: Sequence[Address[T] | Ref[T]]) -> _List[T]
```

Batch-read all ``addresses`` inside the transaction, recording dependencies.

#### `AsyncTx.peek`

```python
async def peek(address: Address[T] | Ref[T]) -> T
```

Read ``address`` immediately without adding a read dependency.

#### `AsyncTx.list`

```python
def list(cls: type[T], parent: Address[Any] | Any) -> AsyncListing[T]
```

Start a guarded `AsyncListing` of children ``cls`` under ``parent``.

#### `AsyncTx.list_unguarded`

```python
def list_unguarded(cls: type[T]) -> AsyncListing[T]
```

Start an unguarded `AsyncListing` of root aggregate ``cls``.

#### `AsyncTx.find_by_unguarded`

```python
async def find_by_unguarded(cls: type[T], fields: Any, values: Any) -> T | None
```

Look up one node by a unique index without adding an index-level dependency.

#### `AsyncTx.list_by_unguarded`

```python
def list_by_unguarded(cls: type[T], fields: Any, values: Any=()) -> AsyncListing[T]
```

Start an unguarded `AsyncListing` over a non-unique secondary index.

### `oliviadb.model.AsyncEntityDb`

```python
class AsyncEntityDb
```

``EntityDb`` for ``async`` code, over the same ``OliviaDbClient``.


```pycon
>>> import asyncio, dataclasses, os
>>> from oliviadb import OliviaDbClient, schema as olv
>>> @olv.aggregate()
... @dataclasses.dataclass
... class Shelf:
...     id: str = olv.key("string(16)")
...     label: str = olv.field(1, "string(40)")
...     count: int = olv.field(2, "int32")
>>> async def _demo():
...     with OliviaDbClient(os.environ["OLIVIADB_SERVER_URL"], api_key=os.environ["OLIVIADB_API_KEY"]) as c:
...         adb = await AsyncEntityDb.open(c, olv.Schema("sdk", 1, Shelf))
...         _ = await adb.insert(Shelf("doc-amodel-1", "SciFi", 2))
...         got = await adb.repository(Shelf).get(adb.ref(Shelf, "doc-amodel-1"))
...         _ = await adb.delete(got)
...         return got.label
>>> asyncio.run(_demo())
'SciFi'
```

#### `AsyncEntityDb.open`

```python
@classmethod
async def open(client: OliviaDbClient, schema: olv.Schema) -> AsyncEntityDb
```

Open and validate ``schema`` against the server; async equivalent of `EntityDb.open`.

#### `AsyncEntityDb.repository`

```python
def repository(cls: type[T]) -> AsyncRepository[T]
```

Return an `AsyncRepository` for entity class ``cls``.

#### `AsyncEntityDb.ref`

```python
def ref(cls: type[T], key: Any) -> Address[T]
```

Build the `Address` of a root aggregate ``cls`` with ``key``.

#### `AsyncEntityDb.insert`

```python
async def insert(entity: T) -> Receipt[T]
```

Insert a new root aggregate ``entity``; a duplicate key raises the class's ``already_exists``
exception, else `DuplicateKeyError`.

#### `AsyncEntityDb.insert_under`

```python
async def insert_under(parent: Address[Any] | Any, entity: T) -> Receipt[T]
```

Insert a new child ``entity`` under ``parent``.

#### `AsyncEntityDb.save`

```python
async def save(entity: T) -> Receipt[T]
```

Persist modified fields of mutable tracked ``entity``, guarded by its loaded version.

#### `AsyncEntityDb.change_case`

```python
async def change_case(loaded: T, new: T) -> Receipt[T]
```

Change the variant case of stored node ``loaded`` to ``new``.

#### `AsyncEntityDb.update`

```python
async def update(before: T, after: T) -> Receipt[T]
```

Persist the diff from tracked ``before`` to ``after``, guarded by ``before``'s version.

#### `AsyncEntityDb.save_by_field`

```python
async def save_by_field(entity: T) -> Receipt[T]
```

Persist modified fields of mutable tracked ``entity``, guarding only the changed fields.

#### `AsyncEntityDb.update_by_field`

```python
async def update_by_field(before: T, after: T) -> Receipt[T]
```

Persist the diff from tracked ``before`` to ``after``, guarding only the changed fields.

#### `AsyncEntityDb.delete`

```python
async def delete(target: Any) -> Receipt[Any]
```

Delete a node by `Address` or tracked entity; async equivalent of
`EntityDb.delete`.

#### `AsyncEntityDb.txn_result`

```python
async def txn_result(key: str) -> TxnResult | None
```

Look up the stored `TxnResult` of an idempotency ``key``, or ``None`` if not stored.

#### `AsyncEntityDb.transaction`

```python
async def transaction(work: Callable[[AsyncTx], Awaitable[R]], *, key: str | None=None) -> R
```

Run ``work`` once as an atomic transaction without automatic conflict retries.

#### `AsyncEntityDb.run_txn`

```python
async def run_txn(work: Callable[[AsyncTx], Awaitable[R]], *, key: str | None=None, max_attempts: int=1 + TXN_RETRIES) -> R
```

Run ``work`` as an atomic transaction, retrying up to ``max_attempts`` times (default
``1 + TXN_RETRIES``) on optimistic conflicts.

When ``key`` already committed, raises `AlreadyCommitted` without running ``work``.
Raises ``ValueError`` if ``max_attempts < 1``.

## Module `oliviadb.native`

Client of OliviaDB's native protocol (``native-protocol.md`` of the specification repository).

One long-lived connection (TCP, TLS or a Unix socket) carries many requests at once, from
several threads. Reads are answered as rows: each node's stored key component and value
bytes, described by type descriptors the connection receives once; a field is decoded only
when it is read (``node.str(f)``, ``node.int(f)``, ``node.decimal(f)``, ...). Writes are
acknowledged with the HTTP API's JSON answer; agent memory and state stay on HTTP
(``OliviaDbClient``)::

    db = NativeClient.connect_tls("localhost", 7655, "token", api_key, ca_file="oliviadb-ca.pem")
    rows = db.get("Customer/C1", {"tree": "true"})
    for n in rows.nodes():
        f = n.desc.field("amount")
        if f:
            print(n.desc.type_name, n.decimal(f))
    db.close()

``Rows.to_json`` gives a result as the HTTP API's JSON answer (for debugging and the contract
tests, which compare the two). Failures raise ``OliviaDbError`` (an error frame: the HTTP
status and problem document), ``NativeProtocolError`` or ``OSError``.

### `oliviadb.native.NativeProtocolError`

```python
class NativeProtocolError(OliviaDbError)
```

A frame the server sent that this client cannot read (a protocol error). It is an
``OliviaDbError`` (status 0: no HTTP status), so one ``except OliviaDbError`` covers it.

### `oliviadb.native.NativeConnectError`

```python
class NativeConnectError(UnavailableError, ConnectionError)
```

The connection could not be made: refused or reset, no answer to the handshake, a TLS handshake
that failed (a certificate the CA does not vouch for) or a server that did not select ALPN
``oliviadb/1``. Nothing was applied. It is retryable, except a certificate that is not trusted.
It is an ``OliviaDbError`` (``UnavailableError``, status 503) and still a ``ConnectionError``
(an ``OSError``), so either ``except`` sees it.

#### `NativeConnectError.failed`

```python
@classmethod
def failed(detail: str, cause: BaseException) -> NativeConnectError
```

The error of a connect that failed with ``cause``.

### `oliviadb.native.Type`

```python
class Type
```

A logical type of a field or key part (``schema.md`` 4.1): ``kind`` is one of string,
bytes, int, decimal, date, timestamp, bool, float64, enum, text, ref.

### `oliviadb.native.parse_type`

```python
def parse_type(t: str) -> Type
```

Parse a native protocol descriptor type expression (such as ``string(40)``, ``decimal(9,2)``,
``int32``, or canonical enum/ref JSON) into a `Type`.

Raises `NativeProtocolError` on an unrecognized or malformed type string.


```pycon
>>> parse_type("decimal(9,2)")
Type(kind='decimal', length=0, signed=True, scale=2, members=())
```

### `oliviadb.native.Field`

```python
class Field
```

A field of a descriptor: where it lies in a node's data and whether the caller sees it.

### `oliviadb.native.KeyPart`

```python
class KeyPart
```

One key part of a native protocol type descriptor: field ``name``, wire ``type``, and
whether it is ordered ``descending``.

### `oliviadb.native.Desc`

```python
class Desc
```

A type descriptor (spec section 5).

#### `Desc.type_name`

```python
type_name: str  # property
```

The node type's name (the last segment of its type path).

#### `Desc.aggregate`

```python
aggregate: str  # property
```

The aggregate's name.

#### `Desc.field`

```python
def field(name: str) -> Field | None
```

A field by name, to read it from nodes of this descriptor.

### `oliviadb.native.decimal_text`

```python
def decimal_text(unscaled: int, scale: int) -> str
```

A decimal's text with ``scale`` digits after the point.

### `oliviadb.native.date_text`

```python
def date_text(days: int) -> str
```

``YYYY-MM-DD`` of days since 1970-01-01.

### `oliviadb.native.timestamp_text`

```python
def timestamp_text(us: int) -> str
```

``YYYY-MM-DDTHH:MM:SS.ffffffZ`` of microseconds since the epoch.

### `oliviadb.native.Node`

```python
class Node
```

One node of a result, read from the frame it came in.

#### `Node.str`

```python
def str(f: Field) -> str | None
```

A string, text, enum member or reference field (fixed strings without their padding);
a masked field's masked text. None: hidden, or not in this node's variant case.

#### `Node.int`

```python
def int(f: Field) -> int | None
```

An integer field.

#### `Node.decimal`

```python
def decimal(f: Field) -> Decimal | None
```

A decimal field.

#### `Node.timestamp`

```python
def timestamp(f: Field) -> _Int | None
```

A timestamp field: microseconds since 1970-01-01T00:00:00Z.

#### `Node.date`

```python
def date(f: Field) -> _Int | None
```

A date field: days since 1970-01-01.

#### `Node.json`

```python
def json(f: Field) -> Any
```

A field's value as the HTTP API's JSON shows it (None: not shown).

#### `Node.key_parts`

```python
def key_parts() -> list[KeyValue]
```

The node's key parts, decoded from its component (``path-keys.md``, format 2).

#### `Node.ordinal`

```python
def ordinal() -> _Str | None
```

The ordinal of a twin, as hexadecimal (``~`` in paths).

#### `Node.segment`

```python
def segment() -> _Str
```

The node's level as a path segment (``key,key~ordinal``, percent-encoded).

#### `Node.to_json`

```python
def to_json(parent: _Str, defaults: bool=True) -> dict[_Str, Any]
```

The node as the HTTP API's JSON shows it, under ``parent`` ("" for a root).

### `oliviadb.native.PathEntry`

```python
class PathEntry
```

A LOOKUP entry for a record whose root the caller's profile does not show.

### `oliviadb.native.trimmed`

```python
def trimmed(desc: Desc, data: bytes) -> list[tuple[int, int, int, int]]
```

Where a value's trimmed fixed strings are (spec section 6.3): for each, its layout offset
and n, and the offset and length of its bytes in the value.

### `oliviadb.native.Rows`

```python
class Rows
```

A read's answer: its frames as received, nodes read from them on demand.

#### `Rows.entries`

```python
def entries() -> Iterator[Node | PathEntry]
```

Every entry (node, or LOOKUP's path-only entry) in order.

#### `Rows.nodes`

```python
def nodes() -> list[Node]
```

The nodes, in order (pre-order for a tree).

#### `Rows.to_json`

```python
def to_json(listing: bool) -> dict[str, Any]
```

The answer as the HTTP API's JSON for a GET of a node (``listing`` false) or a listing.

### `oliviadb.native.find_params`

```python
def find_params(by: Sequence[str], key: Sequence[str], params: Mapping[str, str] | None=None) -> dict[str, str]
```

The query of ``GET /v1/find/{type}``: the fields ``by`` and their values ``key`` (each
percent-encoded, joined by commas) with the parameters of ``lookup``.

### `oliviadb.native.NativeClient`

```python
class NativeClient
```

A native-protocol connection.

Thread-safe: one connection carries many requests at once. Any number of threads call it
at the same time; each request travels on a stream of its own and its answer comes back on
that stream, so answers never cross. Create one per process (per server) and share it; do
not open one per request and do not pool it. One connection holds up to the server's
``max_streams`` requests in flight (default 1024; one more is answered 429). The server
serves one connection's small reads one after another, so a process with many threads that
issue small reads in a tight loop may open a few connections and spread its threads over
them. Calls block the calling thread; from asyncio use ``asyncio.to_thread``.

Lifecycle: ``close()`` (or ``with``) when the application stops; a client nobody holds any
more is closed when it is garbage-collected. A quiet connection sends PING every 60 s
(``keepalive``) so that the server's ``idle_timeout`` (300 s by default) does not close it.
A connection that ended (server restart, failover, network) is not reconnected by this class:
requests on it raise ``UnavailableError`` and ``closed`` is true; ``ReconnectingNativeClient``
connects again by itself. A read can be sent again; for a write whose answer you did not get,
read before you write again. A ``Changes`` stream is read by one thread at a time.

#### `NativeClient.closed`

```python
closed: bool  # property
```

Whether the connection has ended: no request on it can succeed any more.

#### `NativeClient.keepalive`

```python
def keepalive(every: float | None) -> NativeClient
```

The keep-alive interval in seconds: a PING every ``every`` (``None`` or 0: never). The
default, ``KEEPALIVE``, suits the server's default ``idle_timeout`` of 300 s; set a
shorter one for a server whose ``idle_timeout_ms`` is below 60 s.

#### `NativeClient.connect_tcp`

```python
@classmethod
def connect_tcp(host: str, port: int, scheme: str, credential: Token, timeout: float | None=CONNECT_TIMEOUT) -> NativeClient
```

Connects over plain TCP (the server serves plain text on loopback only, unless
configured otherwise) and authenticates with ``scheme`` (``token`` or ``bearer``) and
the credential the HTTP ``Authorization`` header would carry. The connection and the
handshake take at most ``timeout`` seconds (default ``CONNECT_TIMEOUT``, 30; ``None``:
without a limit): a node that accepts and never answers raises ``NativeConnectError`` (an
``OliviaDbError`` and a ``ConnectionError``).

#### `NativeClient.connect_tls`

```python
@classmethod
def connect_tls(host: str, port: int, scheme: str, credential: Token, context: ssl.SSLContext | None=None, *, ca_file: str | None=None, server_name: str | None=None, timeout: float | None=CONNECT_TIMEOUT) -> NativeClient
```

Connects over TLS (spec ``native-protocol.md`` section 1): TLS from the first byte,
ALPN ``oliviadb/1`` offered and required, the certificate chain verified against the
platform's roots or ``ca_file``, TLS 1.2 or 1.3 only, and the server name
(``server_name``, else ``host``) verified against the certificate. A ``context`` of your
own is used as given, with ALPN set on it. A failed handshake raises
``NativeConnectError`` (an ``OliviaDbError`` and a ``ConnectionError``) naming it. The
connection, the TLS handshake and the native handshake take at most ``timeout`` seconds
(default ``CONNECT_TIMEOUT``).


```pycon
>>> import os
>>> host, port = os.environ["OLIVIADB_NATIVE_ADDR"].rsplit(":", 1)
>>> with NativeClient.connect_tls(
...     host, int(port), "token", os.environ["OLIVIADB_API_KEY"], ca_file=os.environ["OLIVIADB_CA_FILE"]
... ) as nc:
...     "aggregates" in nc.catalog()
True
```

#### `NativeClient.connect_unix`

```python
@classmethod
def connect_unix(path: str, scheme: str, credential: Token) -> NativeClient
```

Connects over a Unix socket.

#### `NativeClient.observe`

```python
def observe(on_request: RequestHooks=None, traceparent: str | TraceparentSource | None=None) -> NativeClient
```

Tracing hooks (OliviaDB/oliviadb#111): ``traceparent`` is a W3C ``traceparent`` string or a
function asked for each request (``None`` sends none); it travels as the request's
``traceparent`` parameter, so the server's spans are children of the caller's.
``on_request(RequestEvent)`` is called when each request ends. Returns the client.

#### `NativeClient.add_listener`

```python
def add_listener(fn: Callable[[RequestEvent], None]) -> NativeClient
```

Another ``RequestEvent`` hook next to ``on_request``: several listeners each hear every
request, in the order added (OliviaDB/oliviadb#111). Returns the client.

#### `NativeClient.remove_listener`

```python
def remove_listener(fn: Callable[[RequestEvent], None]) -> NativeClient
```

Removes a hook added with ``add_listener``.

#### `NativeClient.timeout`

```python
def timeout(seconds: float | None) -> NativeClient
```

How long a request waits for its answer (``REQUEST_TIMEOUT``, 30 s, by default; ``None``
or 0: without a limit). When it passes the request is cancelled on the server as far as
that is possible and raises ``OutcomeUnknownError`` for a request that can change data (it
may have been applied: read before you write again) and ``UnavailableError`` for a read. A
change stream waits for its records without limit.

#### `NativeClient.busy_retry`

```python
def busy_retry(seconds: float) -> NativeClient
```

How long a request is sent again while the server answers 503 ``busy`` (``BUSY_RETRY_FOR``,
10 s, by default; 0: not at all, the error is raised at once). The server did not run such a
request, so a write is sent again as well. Returns the client.

#### `NativeClient.get`

```python
def get(path: str, params: Mapping[str, str] | None=None) -> Rows
```

``GET /v1/aggregates/{path}`` (a node, ``tree=true`` with ``each``, or a listing page).

#### `NativeClient.lookup`

```python
def lookup(index: str, params: Mapping[str, str] | None=None) -> Rows
```

``GET /v1/lookup/{index}``.

#### `NativeClient.find`

```python
def find(type: str, by: Sequence[str], key: Sequence[str], params: Mapping[str, str] | None=None) -> tuple[int, Any]
```

``GET /v1/find/{type}``: ask a node type (its path, ``Customer/Card``) by the value of
the fields ``by``; the server chooses the index (no synchronous index of the type that
starts with those fields: 422 ``no-index``, never a scan). The status and the JSON of a
lookup, whose ``index`` names the index used; ``params`` are those of ``lookup``
(``limit``, ``after``, ``from``, ``to``, ``prefix``, ``count``).

#### `NativeClient.search`

```python
def search(aggregate: str, body: Mapping[str, Any]) -> Rows
```

``POST /v1/search/{aggregate}`` with the HTTP body.

#### `NativeClient.txn`

```python
def txn(body: Mapping[str, Any]) -> tuple[int, Any]
```

``POST /v1/txn``: the HTTP route's status and answer. A body with an ``idempotency_key`` is
also sent as the request parameter ``idempotency-key``, and may then be sent again after a
connection was lost (OliviaDB/oliviadb#322). A transaction without a key gets a transaction
handle when the server has ``txn.id``; its unknown outcome carries it.

#### `NativeClient.outcome`

```python
def outcome(txn_id: str) -> Any
```

`oliviadb.OliviaDbClient.outcome` over the native protocol.

#### `NativeClient.features`

```python
def features() -> frozenset[str]
```

The server's capabilities, as the handshake listed them (``GET /v1/capabilities``).

#### `NativeClient.catalog`

```python
def catalog() -> dict[str, Any]
```

``GET /v1/data/catalog`` (route ``CATALOG``, capability ``catalog.native``): the same document.

#### `NativeClient.batch_get`

```python
def batch_get(body: Mapping[str, Any]) -> tuple[int, Any]
```

``POST /v1/aggregates:batchGet`` (route ``BATCH_GET``): several nodes in one snapshot.
A read: it is sent again after a lost connection.

#### `NativeClient.vector_search`

```python
def vector_search(index: str, body: Mapping[str, Any]) -> tuple[int, Any]
```

``POST /v1/vector-search/{index}`` (route ``VECTOR_SEARCH``, spec ``native-protocol.md`` 4.1): a read.

#### `NativeClient.write`

```python
def write(method: str, path: str, body: Mapping[str, Any], idempotency_key: str | None=None, txn_id: str | None=None) -> tuple[int, Any]
```

``POST``, ``PATCH`` or ``DELETE /v1/aggregates/{path}``: the status and JSON answer.
``idempotency_key``: the parameter ``idempotency-key``; ``txn_id``: the write's handle
(parameter ``txn-id``), a fresh one when the server has them and there is no key.

#### `NativeClient.proposal`

```python
def proposal(method: str, path: str='', params: Mapping[str, str] | None=None, body: Any=None) -> tuple[int, Any]
```

A proposals route (``0x08``, core ``docs/proposals.md``): ``path`` is what follows
``/v1/proposals`` (empty, ``{id}`` or ``{id}/approve|reject|withdraw``), ``method`` GET
or POST, ``params`` the listing's ``status``, ``limit``, ``after``; the status and the
JSON answer.

#### `NativeClient.proposal_submit`

```python
def proposal_submit(reason: str, ops: list[Mapping[str, Any]], expires_in: str | int | None=None) -> Any
```

Propose a change set (``POST /v1/proposals``): ``ops`` are ``{"op": "insert|update|delete",
"path", "fields"}``; stored with the versions read, applied only when a profile that approves
the author's profile says so. Returns the pending proposal.

#### `NativeClient.proposals`

```python
def proposals(status: str | None=None, limit: int | None=None, after: str | None=None) -> Any
```

``GET /v1/proposals``: ``{"proposals", "next"}``, oldest first; ``next`` is the next ``after``.

#### `NativeClient.get_proposal`

```python
def get_proposal(id: str) -> Any
```

``GET /v1/proposals/{id}``: the operations as differences under the caller's profile.

#### `NativeClient.approve_proposal`

```python
def approve_proposal(id: str, reason: str='') -> Any
```

Apply a pending proposal as one transaction; a changed record is 409 ``proposal-stale``.

#### `NativeClient.reject_proposal`

```python
def reject_proposal(id: str, reason: str) -> Any
```

Reject a pending proposal; the reason is required.

#### `NativeClient.withdraw_proposal`

```python
def withdraw_proposal(id: str, reason: str='') -> Any
```

The author takes a pending proposal back.

#### `NativeClient.layout_get`

```python
def layout_get(layout_id: str) -> tuple[int, Any]
```

The numbered fields of a registered writer layout (read scope).

#### `NativeClient.admin_layouts`

```python
def admin_layouts(layout_id: str | None=None) -> tuple[int, Any]
```

List registered layouts, or retrieve one and its sources by id (admin).

#### `NativeClient.agg_erase_subject`

```python
def agg_erase_subject(aggregate: str, subject: str, request_state: str | None=None) -> tuple[int, Any]
```

Irreversibly erase an aggregate subject (admin). It needs the confirmation of another
principal with the admin scope: the first call answers ``(202, {"input_required": ...,
"request_state": ...})``; after the other principal confirmed at the URL in it, call again
with that ``request_state`` to erase.

#### `NativeClient.admin_report`

```python
def admin_report(which: str) -> tuple[int, Any]
```

The operator report (stats or check; admin).

#### `NativeClient.memory_index_purge`

```python
def memory_index_purge() -> tuple[int, Any]
```

Compact deleted recall-index entries out of the live files (admin).

#### `NativeClient.changes`

```python
def changes(paths: list[str], start: str, buffer: int=DEFAULT_CHANGE_CREDIT) -> Changes
```

The change stream of native aggregates under ``paths``, from a position (``start``,
``now`` or a record's), until the returned ``Changes`` is closed. It returns when the server
has fixed the stream's start (``STARTED``): ``Changes.start_position`` is that position, and
a write made after this returns is on the stream. A server older than 0.6 sends no
acknowledgement: ``start_position`` is ``None`` and the start was fixed when the server first
read the log, so a write made right after may fall before it.

At most ``buffer`` records are sent ahead of the reader (credit): a slow reader slows the
stream and nothing is dropped. A server without credit (older than 0.6) pushes what it
finds; the stream then keeps at most ``CHANGE_BUFFER_WITHOUT_CREDIT`` frames and fails with
``change-buffer-full``. This raw stream ends with the server's errors (``stream-paused``);
``Db.watch_started`` resumes by itself.

#### `NativeClient.layout_fields`

```python
def layout_fields(layout: str) -> tuple[tuple[int, str, str], ...] | None
```

The fields of a writer layout a descriptor of this connection described: (number, name,
type text) each, the fixed, variant-case and tail fields (spec native-protocol.md 5).

#### `NativeClient.close`

```python
def close() -> None
```

Closes the connection: requests in flight and later ones raise ``OutcomeUnknownError`` /
``UnavailableError`` ("closed by the client").

### `oliviadb.native.Change`

```python
class Change
```

One change record.

#### `Change.to_json`

```python
def to_json() -> dict[str, Any]
```

The record as the HTTP change stream's JSON object.

### `oliviadb.native.Changes`

```python
class Changes
```

A change stream (``CHANGES``): its records as they come. Read by one thread at a time; it
shares the connection with other requests, and ``close()`` cancels it.

#### `Changes.start_confirmed`

```python
start_confirmed: bool  # property
```

Whether the server acknowledged the start (``start_position`` is not ``None``).

#### `Changes.close`

```python
def close() -> None
```

Cancel the stream. A ``next()`` that is waiting (in another thread) wakes and raises
``StopIteration``, and so does every later one. Safe to call more than once.

### `oliviadb.native.ReconnectingNativeClient`

```python
class ReconnectingNativeClient
```

A native connection that connects again by itself (server restart, failover, network): the
typed database (``Db(client)``) lives across restarts. It makes a connection when the first
request needs one and again whenever the connection has ended, until ``close()``.

What is sent again after a connection ended is decided by what could have happened to the
request: one that never left (the connection had ended before) is sent on a new connection, and
so is a read that got no answer; a write that was sent and got no answer is never sent again
and raises ``OutcomeUnknownError``: read before you write again. A refusal by the server
(conflict, not found, ...) is not sent again. Thread-safe.

#### `ReconnectingNativeClient.timeout`

```python
def timeout(seconds: float | None) -> ReconnectingNativeClient
```

``NativeClient.timeout`` for this connection and every one it makes later.

#### `ReconnectingNativeClient.tls`

```python
@classmethod
def tls(nodes: Sequence[str], scheme: str, credential: Token, *, context: ssl.SSLContext | None=None, ca_file: str | None=None, server_name: str | None=None, timeout: float | None=CONNECT_TIMEOUT, retry_for: float=RETRY_FOR, retries: int=3) -> ReconnectingNativeClient
```

`tcp` over TLS (`NativeClient.connect_tls`): ``nodes`` (``host:port`` each)
tried in order, the one that answered last first; a node that does not connect, finish the
TLS handshake and answer the native handshake within ``timeout`` seconds is given up.

#### `ReconnectingNativeClient.tcp`

```python
@classmethod
def tcp(nodes: Sequence[str], scheme: str, credential: Token, timeout: float | None=CONNECT_TIMEOUT, *, retry_for: float=RETRY_FOR, retries: int=3) -> ReconnectingNativeClient
```

Plain TCP to ``nodes`` (``host:port`` each), tried in order, the one that answered last
first. A node that does not connect and answer the handshake within ``timeout`` seconds is
given up and the next one tried.

#### `ReconnectingNativeClient.closed`

```python
closed: bool  # property
```

Whether ``close()`` was called: a reconnecting client is otherwise never closed.

#### `ReconnectingNativeClient.connection`

```python
def connection() -> NativeClient
```

The connection requests go through now, made when there is none or it has ended. The
connector runs without the client's lock (callers that need no new connection never wait
for it), one connect at a time; after failed connects the next waits a little longer each
time (50 ms, doubling, at most 1 s).

#### `ReconnectingNativeClient.observe`

```python
def observe(on_request: RequestHooks=None, traceparent: str | TraceparentSource | None=None) -> ReconnectingNativeClient
```

``NativeClient.observe`` for this connection and every one it makes later.

#### `ReconnectingNativeClient.add_reconnect_listener`

```python
def add_reconnect_listener(fn: Callable[[ReconnectEvent], None]) -> ReconnectingNativeClient
```

``fn(ReconnectEvent)`` is called each time this client connects (again) or fails to
(OliviaDB/oliviadb#111): the first connect, one after the connection ended, one that failed.

#### `ReconnectingNativeClient.add_listener`

```python
def add_listener(fn: Callable[[RequestEvent], None]) -> ReconnectingNativeClient
```

``NativeClient.add_listener`` for this connection and every one it makes later.

#### `ReconnectingNativeClient.remove_listener`

```python
def remove_listener(fn: Callable[[RequestEvent], None]) -> ReconnectingNativeClient
```

Removes a hook added with ``add_listener``.

#### `ReconnectingNativeClient.get`

```python
def get(path: str, params: Mapping[str, str] | None=None) -> Rows
```

Read a node or listing at ``path`` over the native protocol, reconnecting on retryable
transport failures. Delegates to `NativeClient.get`.

#### `ReconnectingNativeClient.lookup`

```python
def lookup(index: str, params: Mapping[str, str] | None=None) -> Rows
```

Query secondary index ``index`` over the native protocol, reconnecting on retryable
transport failures. Delegates to `NativeClient.lookup`.

#### `ReconnectingNativeClient.search`

```python
def search(aggregate: str, body: Mapping[str, Any]) -> Rows
```

Full-text search ``aggregate`` over the native protocol, reconnecting on retryable
transport failures. Delegates to `NativeClient.search`.

#### `ReconnectingNativeClient.txn`

```python
def txn(body: Mapping[str, Any]) -> tuple[int, Any]
```

Run a transaction over the native protocol.

Resends on transport failure only when ``body`` carries an ``idempotency_key``; otherwise
raises `OutcomeUnknownError` if the connection drops after sending.

#### `ReconnectingNativeClient.outcome`

```python
def outcome(txn_id: str) -> Any
```

`oliviadb.OliviaDbClient.outcome` over the native protocol.

#### `ReconnectingNativeClient.features`

```python
def features() -> frozenset[str]
```

`NativeClient.features`.

#### `ReconnectingNativeClient.catalog`

```python
def catalog() -> dict[str, Any]
```

`NativeClient.catalog`.

#### `ReconnectingNativeClient.batch_get`

```python
def batch_get(body: Mapping[str, Any]) -> tuple[int, Any]
```

Batch-read up to 100 paths over the native protocol, reconnecting on retryable failures.
Delegates to `NativeClient.batch_get`.

#### `ReconnectingNativeClient.vector_search`

```python
def vector_search(index: str, body: Mapping[str, Any]) -> tuple[int, Any]
```

Run a vector search against ``index`` over the native protocol, reconnecting on retryable
failures. Delegates to `NativeClient.vector_search`.

#### `ReconnectingNativeClient.write`

```python
def write(method: str, path: str, body: Mapping[str, Any], idempotency_key: str | None=None, txn_id: str | None=None) -> tuple[int, Any]
```

Send a single-node write (``POST``, ``PUT``, ``PATCH``, or ``DELETE``) over the native
protocol. Resends after a lost answer only when ``idempotency_key`` is set.

#### `ReconnectingNativeClient.changes`

```python
def changes(paths: list[str], start: str='now', buffer: int=DEFAULT_CHANGE_CREDIT) -> Changes
```

The change stream on one connection: it does not resume on another after a restart
(``Db.watch_started`` does).

#### `ReconnectingNativeClient.layout_fields`

```python
def layout_fields(layout: str) -> tuple[tuple[int, str, str], ...] | None
```

Return cached ``(number, name, type)`` field tuples for ``layout`` on the active
connection, or ``None`` if not connected or not yet received.

#### `ReconnectingNativeClient.close`

```python
def close() -> None
```

Closes the connection; later requests raise ``UnavailableError``.

## Module `oliviadb.native_async`

The native protocol on asyncio (OliviaDB/oliviadb#105): ``AsyncNativeClient``.

``NativeClient`` blocks its thread; ``AsyncNativeClient`` is the same protocol on
``asyncio.open_connection``: one reader task, requests that are coroutines and share the one
connection, a change stream read with ``async for``, no worker thread::

    async with await AsyncNativeClient.connect_tcp("localhost", 7655, "token", api_key) as db:
        rows = await db.get("Customer/C1", {"tree": "true"})     # the same Rows as NativeClient
        async with db.changes(\["Customer/**"], "now") as changes:
            async for change in changes:
                ...

**Cancellation.** A task that is cancelled while it waits for a request (``asyncio.timeout``,
``Task.cancel``, ``asyncio.wait_for``) sends CANCEL for the request's stream (spec
``native-protocol.md`` section 3), so the server stops the work; so does ``AsyncChanges.aclose()``.
A write that was cancelled after it was sent may have been applied: read before you write again.

**Time limits.** The connection and the handshake take at most ``timeout`` seconds
(``NativeConnectError``); the same limit bounds each write after the handshake, and a write that does
not finish closes the connection (the next frame would follow a partial one). A request waits
``REQUEST_TIMEOUT`` seconds for its answer (``timeout()``).

Not here yet: reconnecting (use ``ReconnectingNativeClient`` through ``asyncio.to_thread``, or connect
again yourself), tracing hooks, and the typed ``Db`` over it (``oliviadb.aio.AsyncDb`` runs the typed
requests on threads); see docs/gaps.

### `oliviadb.native_async.AsyncNativeClient`

```python
class AsyncNativeClient
```

A native-protocol connection for asyncio; see the module's text. Create it with
``await AsyncNativeClient.connect_tcp(...)`` or ``connect_tls(...)``; ``async with`` closes it.

#### `AsyncNativeClient.observe`

```python
def observe(on_request: RequestHooks=None, traceparent: str | TraceparentSource | None=None) -> AsyncNativeClient
```

Tracing hooks (OliviaDB/oliviadb#111), as ``NativeClient.observe``: ``traceparent`` is a W3C
``traceparent`` string or a function asked for each request (it is sent as the request's
``traceparent`` parameter), ``on_request(RequestEvent)`` is called when each request ends (not
for a cancelled one's answer: its ``status`` is 0). Returns the client.

#### `AsyncNativeClient.add_listener`

```python
def add_listener(fn: Callable[[RequestEvent], None]) -> AsyncNativeClient
```

Another ``RequestEvent`` hook next to ``on_request``: several listeners each hear every
request, in the order added (OliviaDB/oliviadb#111). Returns the client.

#### `AsyncNativeClient.remove_listener`

```python
def remove_listener(fn: Callable[[RequestEvent], None]) -> AsyncNativeClient
```

Removes a hook added with ``add_listener``.

#### `AsyncNativeClient.connect_tcp`

```python
@classmethod
async def connect_tcp(host: str, port: int, scheme: str, credential: AsyncToken, timeout: float | None=CONNECT_TIMEOUT) -> AsyncNativeClient
```

Connects over plain TCP and authenticates (as ``NativeClient.connect_tcp``); the connection
and the handshake take at most ``timeout`` seconds, also the limit of each later write.

#### `AsyncNativeClient.connect_tls`

```python
@classmethod
async def connect_tls(host: str, port: int, scheme: str, credential: AsyncToken, context: Any=None, *, ca_file: str | None=None, server_name: str | None=None, timeout: float | None=CONNECT_TIMEOUT) -> AsyncNativeClient
```

Connects over TLS (as ``NativeClient.connect_tls``): ALPN ``oliviadb/1`` required, the
chain and the server name verified; a failed handshake is ``NativeConnectError``.


```pycon
>>> import asyncio, os
>>> async def _demo():
...     host, port = os.environ["OLIVIADB_NATIVE_ADDR"].rsplit(":", 1)
...     async with await AsyncNativeClient.connect_tls(
...         host, int(port), "token", os.environ["OLIVIADB_API_KEY"], ca_file=os.environ["OLIVIADB_CA_FILE"]
...     ) as nc:
...         return "aggregates" in await nc.catalog()
>>> asyncio.run(_demo())
True
```

#### `AsyncNativeClient.closed`

```python
closed: bool  # property
```

Whether the connection has ended: no request on it can succeed any more.

#### `AsyncNativeClient.timeout`

```python
def timeout(seconds: float | None) -> AsyncNativeClient
```

How long a request waits for its answer (``REQUEST_TIMEOUT`` by default; ``None`` or 0:
without a limit). When it passes the request is cancelled on the server and raises
``OutcomeUnknownError`` for a write, ``UnavailableError`` for a read.

#### `AsyncNativeClient.busy_retry`

```python
def busy_retry(seconds: float) -> AsyncNativeClient
```

How long a request is sent again while the server answers 503 ``busy`` (``BUSY_RETRY_FOR``,
10 s, by default; 0: not at all, the error is raised at once). The server did not run such a
request, so a write is sent again as well. Returns the client.

#### `AsyncNativeClient.aclose`

```python
async def aclose() -> None
```

Closes the connection: requests in flight and later ones raise ``OutcomeUnknownError`` /
``UnavailableError`` ("closed by the client").

#### `AsyncNativeClient.get`

```python
async def get(path: str, params: Mapping[str, str] | None=None) -> Rows
```

``GET /v1/aggregates/{path}`` (a node, ``tree=true`` with ``each``, or a listing page).

#### `AsyncNativeClient.lookup`

```python
async def lookup(index: str, params: Mapping[str, str] | None=None) -> Rows
```

``GET /v1/lookup/{index}``.

#### `AsyncNativeClient.find`

```python
async def find(type: str, by: Sequence[str], key: Sequence[str], params: Mapping[str, str] | None=None) -> tuple[int, Any]
```

``GET /v1/find/{type}`` as ``NativeClient.find``: the server chooses the index of the
type that starts with the fields ``by`` (422 ``no-index`` without one, never a scan).

#### `AsyncNativeClient.search`

```python
async def search(aggregate: str, body: Mapping[str, Any]) -> Rows
```

``POST /v1/search/{aggregate}`` with the HTTP body.

#### `AsyncNativeClient.txn`

```python
async def txn(body: Mapping[str, Any]) -> tuple[int, Any]
```

``POST /v1/txn``: the HTTP route's status and answer (an ``idempotency_key`` of the body is
also the request parameter ``idempotency-key``, and a transaction handle is added, as in
``NativeClient.txn``).

#### `AsyncNativeClient.outcome`

```python
async def outcome(txn_id: str) -> Any
```

`oliviadb.OliviaDbClient.outcome` over the native protocol.

#### `AsyncNativeClient.features`

```python
async def features() -> frozenset[str]
```

`oliviadb.native.NativeClient.features`.

#### `AsyncNativeClient.catalog`

```python
async def catalog() -> dict[str, Any]
```

`oliviadb.native.NativeClient.catalog`.

#### `AsyncNativeClient.batch_get`

```python
async def batch_get(body: Mapping[str, Any]) -> tuple[int, Any]
```

``POST /v1/aggregates:batchGet``: several nodes in one snapshot.

#### `AsyncNativeClient.vector_search`

```python
async def vector_search(index: str, body: Mapping[str, Any]) -> tuple[int, Any]
```

``POST /v1/vector-search/{index}`` (route ``VECTOR_SEARCH``): a read.

#### `AsyncNativeClient.write`

```python
async def write(method: str, path: str, body: Mapping[str, Any], idempotency_key: str | None=None, txn_id: str | None=None) -> tuple[int, Any]
```

``POST``, ``PATCH`` or ``DELETE /v1/aggregates/{path}``: the status and JSON answer.
``idempotency_key`` and ``txn_id`` as in ``NativeClient.write``.

#### `AsyncNativeClient.proposal`

```python
async def proposal(method: str, path: str='', params: Mapping[str, str] | None=None, body: Any=None) -> tuple[int, Any]
```

A proposals route (``0x08``), as ``NativeClient.proposal``.

#### `AsyncNativeClient.changes`

```python
def changes(paths: list[str], start: str, buffer: int=DEFAULT_CHANGE_CREDIT) -> AsyncChanges
```

The change stream of native aggregates under ``paths``, from a position (``start``, ``now``
or a record's): ``async with db.changes(...) as c: async for change in c``.

#### `AsyncNativeClient.layout_fields`

```python
def layout_fields(layout: str) -> tuple[tuple[int, str, str], ...] | None
```

The fields of a writer layout a descriptor of this connection described.

### `oliviadb.native_async.AsyncChanges`

```python
class AsyncChanges
```

A change stream of an ``AsyncNativeClient``: ``async for change in changes``. It starts at the
first ``async for`` / ``async with``; ``aclose()`` (or leaving the ``async with``) cancels it on the
server.

#### `AsyncChanges.start_confirmed`

```python
start_confirmed: bool  # property
```

Whether the server acknowledged the start (``start_position`` is not ``None``).

#### `AsyncChanges.started`

```python
async def started() -> str | None
```

Opens the stream and returns when the server has fixed its start (``STARTED``): a write
made after this returns is on the stream. Returns the start position, or ``None`` against a
server that does not acknowledge (older than 0.6; the start is then unconfirmed).

#### `AsyncChanges.aclose`

```python
async def aclose() -> None
```

Cancels the stream on the server. Safe to call more than once.

### `oliviadb.native_async.ReconnectingAsyncNativeClient`

```python
class ReconnectingAsyncNativeClient
```

An `AsyncNativeClient` that connects again by itself (server restart, failover,
network), as ``ReconnectingNativeClient`` does for blocking code (OliviaDB/oliviadb#105). It makes
a connection when the first request needs one and again whenever the connection has ended, until
``aclose()``; after failed connects the next waits a little longer (``asyncio.sleep``: 50 ms,
doubling, at most 1 s).

What is sent again after a connection ended is decided by what could have happened to the
request: one that never left is sent on a new connection, and so is a read that got no answer; a
write that was sent and got no answer is never sent again and raises ``OutcomeUnknownError``: read
before you write again. A refusal by the server is not sent again.

#### `ReconnectingAsyncNativeClient.tcp`

```python
@classmethod
def tcp(nodes: Sequence[str], scheme: str, credential: AsyncToken, *, timeout: float | None=CONNECT_TIMEOUT, retry_for: float=RETRY_FOR, retries: int=3) -> ReconnectingAsyncNativeClient
```

``nodes`` (``host:port`` each) tried in order, the one that answered last first.

#### `ReconnectingAsyncNativeClient.tls`

```python
@classmethod
def tls(nodes: Sequence[str], scheme: str, credential: AsyncToken, *, context: ssl.SSLContext | None=None, ca_file: str | None=None, server_name: str | None=None, timeout: float | None=CONNECT_TIMEOUT, retry_for: float=RETRY_FOR, retries: int=3) -> ReconnectingAsyncNativeClient
```

`tcp` over TLS (`AsyncNativeClient.connect_tls`).

#### `ReconnectingAsyncNativeClient.closed`

```python
closed: bool  # property
```

Whether ``aclose()`` was called: a reconnecting client is otherwise never closed.

#### `ReconnectingAsyncNativeClient.timeout`

```python
def timeout(seconds: float | None) -> ReconnectingAsyncNativeClient
```

``AsyncNativeClient.timeout`` for this connection and every one it makes later.

#### `ReconnectingAsyncNativeClient.observe`

```python
def observe(on_request: RequestHooks=None, traceparent: str | TraceparentSource | None=None) -> ReconnectingAsyncNativeClient
```

``AsyncNativeClient.observe`` for this connection and every one it makes later.

#### `ReconnectingAsyncNativeClient.add_reconnect_listener`

```python
def add_reconnect_listener(fn: Callable[[ReconnectEvent], None]) -> ReconnectingAsyncNativeClient
```

``ReconnectingNativeClient.add_reconnect_listener`` (OliviaDB/oliviadb#111).

#### `ReconnectingAsyncNativeClient.add_listener`

```python
def add_listener(fn: Callable[[RequestEvent], None]) -> ReconnectingAsyncNativeClient
```

``AsyncNativeClient.add_listener`` for this connection and every one it makes later.

#### `ReconnectingAsyncNativeClient.remove_listener`

```python
def remove_listener(fn: Callable[[RequestEvent], None]) -> ReconnectingAsyncNativeClient
```

Removes a hook added with ``add_listener``.

#### `ReconnectingAsyncNativeClient.connection`

```python
async def connection() -> AsyncNativeClient
```

The connection requests go through now, made when there is none or it has ended.

#### `ReconnectingAsyncNativeClient.get`

```python
async def get(path: str, params: Mapping[str, str] | None=None) -> Rows
```

Read a node or listing at ``path`` asynchronously, reconnecting on retryable failures.
Delegates to `AsyncNativeClient.get`.

#### `ReconnectingAsyncNativeClient.lookup`

```python
async def lookup(index: str, params: Mapping[str, str] | None=None) -> Rows
```

Query secondary index ``index`` asynchronously, reconnecting on retryable failures.
Delegates to `AsyncNativeClient.lookup`.

#### `ReconnectingAsyncNativeClient.find`

```python
async def find(type: str, by: Sequence[str], key: Sequence[str], params: Mapping[str, str] | None=None) -> tuple[int, Any]
```

Find nodes of ``type`` by indexed fields ``by`` with values ``key`` asynchronously,
reconnecting on retryable failures. Delegates to `AsyncNativeClient.find`.

#### `ReconnectingAsyncNativeClient.search`

```python
async def search(aggregate: str, body: Mapping[str, Any]) -> Rows
```

Full-text search ``aggregate`` asynchronously, reconnecting on retryable failures.
Delegates to `AsyncNativeClient.search`.

#### `ReconnectingAsyncNativeClient.txn`

```python
async def txn(body: Mapping[str, Any]) -> tuple[int, Any]
```

Run a transaction asynchronously over the native protocol. Resends after a lost answer
only when ``body`` carries an ``idempotency_key``.

#### `ReconnectingAsyncNativeClient.outcome`

```python
async def outcome(txn_id: str) -> Any
```

Query the committed or refused outcome of ``txn_id`` asynchronously, reconnecting on
retryable failures. Delegates to `AsyncNativeClient.outcome`.

#### `ReconnectingAsyncNativeClient.features`

```python
async def features() -> frozenset[str]
```

`AsyncNativeClient.features`.

#### `ReconnectingAsyncNativeClient.catalog`

```python
async def catalog() -> dict[str, Any]
```

`AsyncNativeClient.catalog`.

#### `ReconnectingAsyncNativeClient.batch_get`

```python
async def batch_get(body: Mapping[str, Any]) -> tuple[int, Any]
```

Batch-read up to 100 paths asynchronously, reconnecting on retryable failures.
Delegates to `AsyncNativeClient.batch_get`.

#### `ReconnectingAsyncNativeClient.vector_search`

```python
async def vector_search(index: str, body: Mapping[str, Any]) -> tuple[int, Any]
```

Run a vector search against ``index`` asynchronously, reconnecting on retryable failures.
Delegates to `AsyncNativeClient.vector_search`.

#### `ReconnectingAsyncNativeClient.write`

```python
async def write(method: str, path: str, body: Mapping[str, Any], idempotency_key: str | None=None, txn_id: str | None=None) -> tuple[int, Any]
```

Send a single-node write asynchronously over the native protocol. Resends after a lost
answer only when ``idempotency_key`` is set.

#### `ReconnectingAsyncNativeClient.proposal`

```python
async def proposal(method: str, path: str='', params: Mapping[str, str] | None=None, body: Any=None) -> tuple[int, Any]
```

Send a proposal route request (create, inspect, approve, or reject) asynchronously,
reconnecting on retryable failures. Delegates to `AsyncNativeClient.proposal`.

#### `ReconnectingAsyncNativeClient.changes`

```python
def changes(paths: list[str], start: str='now', buffer: int=DEFAULT_CHANGE_CREDIT) -> AsyncChanges
```

The change stream on one connection: it does not resume on another after a restart.

#### `ReconnectingAsyncNativeClient.layout_fields`

```python
def layout_fields(layout: str) -> tuple[tuple[int, str, str], ...] | None
```

Return cached ``(number, name, type)`` field tuples for ``layout`` on the active
connection, or ``None`` if not connected or not yet received.

#### `ReconnectingAsyncNativeClient.aclose`

```python
async def aclose() -> None
```

Closes the connection; later requests raise ``UnavailableError``.

## Module `oliviadb.pytest_plugin`

pytest fixtures for tests against a real OliviaDB: ``oliviadb_container`` and ``oliviadb_server``.

The plugin is registered with pytest when the ``oliviadb`` package is installed (the ``pytest11``
entry point); ``pytest -p no:oliviadb`` turns it off. Both fixtures are session-scoped and stop the
server at the end of the session.

* ``oliviadb_container``: an ``OliviaDbContainer`` of the image named by ``OLIVIADB_IMAGE``. The test is
  skipped when the variable is not set or Docker is missing.
* ``oliviadb_server``: an ``OliviaDbServer`` (the ``oliviadb-server`` binary in ``OLIVIADB_SERVER_BIN``
  as a process, no Docker). The test is skipped when the variable is not set.

The constructor arguments (``schema``, ``keys``, ``name``, ``port_range``, ...) come from the session
fixtures ``oliviadb_container_options`` and ``oliviadb_server_options``, which return ``{}``; override
them in your ``conftest.py``::

    @pytest.fixture(scope="session")
    def oliviadb_container_options():
        return {"schema": "ledger.olv", "keys": {"teller": {}}}

### `oliviadb.pytest_plugin.oliviadb_container_options`

```python
def oliviadb_container_options() -> dict[str, Any]
```

Arguments of ``OliviaDbContainer`` beyond the image (override in a ``conftest.py``).

### `oliviadb.pytest_plugin.oliviadb_server_options`

```python
def oliviadb_server_options() -> dict[str, Any]
```

Arguments of ``OliviaDbServer`` (override in a ``conftest.py``).

### `oliviadb.pytest_plugin.oliviadb_container`

```python
def oliviadb_container(oliviadb_container_options: dict[str, Any]) -> Iterator[OliviaDbContainer]
```

Session-scoped pytest fixture yielding a started `oliviadb.testing.OliviaDbContainer`.

Reads the image from ``OLIVIADB_IMAGE`` and skips the test when the variable is unset or
``docker`` is unavailable. Override `oliviadb_container_options` to pass constructor
options.

### `oliviadb.pytest_plugin.oliviadb_server`

```python
def oliviadb_server(oliviadb_server_options: dict[str, Any]) -> Iterator[OliviaDbServer]
```

Session-scoped pytest fixture yielding a started `oliviadb.testing.OliviaDbServer`.

Uses ``binary`` from `oliviadb_server_options` or ``OLIVIADB_SERVER_BIN`` and skips the
test when neither is configured.

## Module `oliviadb.schema`

Code-first schemas: dataclasses with metadata become the ``.olv`` schema text.

    from dataclasses import dataclass
    from oliviadb import schema as olv

    @olv.aggregate()
    @dataclass
    class Customer:
        id: str = olv.key("string(12)")
        name: str = olv.field("string(80)", pii="name")

    @olv.child(Customer, unique=True)
    @dataclass
    class Account:
        number: str = olv.key("string(20)")
        balance: Decimal = olv.field("decimal(18,2)")

    bank = olv.Schema("bank", 1, Customer, Account)
    print(bank.olv())

The ``.olv`` text is the source of truth (docs/schema-language.md): this module only writes it,
in the layout of ``oliviadb schema fmt``. Nothing is inferred that the schema language needs
spelled out: a text type with a size (``string(80)``) and a decimal's precision and scale are
written by the class's author. Field numbers are kept in the schema's lock file.
``bool``, ``int`` (``int64``),
``float`` (``float64``), ``date``, ``datetime`` (``timestamp``) and unsized ``str`` (``text``)
need no type, and an ``enum.Enum`` becomes ``enum { NAME = "value" }``.

``python -m oliviadb.schema MODULE [--out FILE] [--plan DEPLOYED]`` emits (and plans) the
schema of the module's ``SCHEMA`` object. ``Schema.deploy_dev`` is the opt-in, dev-only deploy
(it refuses incompatible changes; production uses ``oliviadb schema plan`` and a deploy).

### `oliviadb.schema.SchemaError`

```python
class SchemaError(Exception)
```

A class does not describe a valid schema (the message names the class and field).


```pycon
>>> try:
...     Schema("bad", 1, object).olv()
... except SchemaError as e:
...     "object" in str(e)
True
```

### `oliviadb.schema.DeployRefused`

```python
class DeployRefused(SchemaError)
```

``oliviadb schema plan`` refused the change, or the dev deploy was not switched on.

### `oliviadb.schema.string`

```python
def string(n: int, collation: str | None=None) -> str
```

Return a schema ``string(n)`` type expression, with optional ``collation``.


```pycon
>>> string(40)
'string(40)'
>>> string(40, "nocase")
'string(40, nocase)'
```

### `oliviadb.schema.decimal`

```python
def decimal(precision: int, scale: int | None=None) -> str
```

Return a schema ``decimal(precision[,scale])`` type expression.


```pycon
>>> decimal(12, 2)
'decimal(12,2)'
```

### `oliviadb.schema.bytes_`

```python
def bytes_(n: int) -> str
```

Return a schema ``bytes(n)`` fixed-maximum-length byte string type expression.


```pycon
>>> bytes_(16)
'bytes(16)'
```

### `oliviadb.schema.ref`

```python
def ref(path: str, on_delete: str | None=None) -> str
```

Return a schema ``ref <path>`` type expression, with optional ``on_delete`` action
(for example ``"restrict"``, ``"cascade"`` or ``"set null"``).


```pycon
>>> ref("Customer", on_delete="restrict")
'ref Customer on delete restrict'
```

### `oliviadb.schema.key`

```python
def key(type: str | None=None, *, desc: bool=False) -> Any
```

A key part of the record (a dataclass field, in the order of the class).

### `oliviadb.schema.field`

```python
def field(number: int | str | None=None, type: str | None=None, *, pii: bool | str=False, label: str | None=None, description: str | None=None, optional: bool=False, renamed_from: str | Sequence[str]=()) -> Any
```

A field. Its number may be left out (``field()``, ``field("string(80)")``): ``oliviadb`` keeps
the numbers in the schema's lock file, and a renamed field then says ``renamed_from``. A number
that is written is the field's identity, never reused for another type.

``optional=True`` declares the field ``optional`` (it may have no value). So does a type hint
of ``Optional[X]`` or ``X | None``.

### `oliviadb.schema.children`

```python
def children() -> Any
```

The fetched children of one type: ``orders: Children[Order] = olv.children()``. Not a field
of the schema.

### `oliviadb.schema.version`

```python
def version() -> Any
```

Shows the version the node was read at: ``version: Version = olv.version()``. Not a field of
the schema; ``None`` on an object the application made.

### `oliviadb.schema.projection`

```python
def projection(of: type) -> typing.Callable[[_C], _C]
```

A class that reads part of the node of ``of``: it declares the fields it reads (``olv.field()``
takes the type from ``of``) and is read only.

### `oliviadb.schema.value`

```python
def value() -> _C
```

A value type: a frozen dataclass of one field, stored as that field.

### `oliviadb.schema.condition`

```python
def condition(name: str, expression: str, *, raises: type[Exception] | None=None) -> Any
```

``condition NAME: [after] EXPRESSION`` of a node type (``schema.md`` 4.13): a class attribute
without an annotation, asked for by ``tx.require(address, lambda c: c.attribute)``.

### `oliviadb.schema.aggregate`

```python
def aggregate(name: str | None=None, *, root: str | None=None, ordered: bool=False, duplicate: bool=False, subject: str | None=None, history: str | None=None, removed: Sequence[str]=(), not_found: type[Exception] | None=None, already_exists: type[Exception] | None=None, discriminator: str | None=None, discriminator_number: int | None=None) -> typing.Callable[[_C], _C]
```

Marks a dataclass as an aggregate's root type. ``removed`` names fields that are gone on
purpose (needed when the same change adds a field). ``discriminator`` names the field of a
``variant on``, whose cases are `case` classes.

### `oliviadb.schema.child`

```python
def child(parent: type, name: str | None=None, *, unique: bool=False, duplicate: bool=False, ordered: bool=False, removed: Sequence[str]=(), not_found: type[Exception] | None=None, already_exists: type[Exception] | None=None, discriminator: str | None=None, discriminator_number: int | None=None) -> typing.Callable[[_C], _C]
```

Marks a dataclass as a child type of ``parent``; ``duplicate`` allows twins.

### `oliviadb.schema.Index`

```python
class Index
```

``index NAME on PATH(FIELD [desc], ...) [unique] [async]``; ``on`` is a marked class.

### `oliviadb.schema.Profile`

```python
class Profile
```

A profile, its settings and grants written as the schema language writes them.

### `oliviadb.schema.Schema`

```python
class Schema
```

The classes of one schema file: ``Schema(name, version, *classes, indexes=, profiles=)``.


```pycon
>>> from dataclasses import dataclass
>>> @aggregate("Customer", history="7y")
... @dataclass
... class Customer:
...     id: str = key("string(12)")
...     name: str = field(1, "string(80)")
>>> @child(Customer, "Order", unique=True)
... @dataclass
... class Order:
...     seq: int = key("int64")
>>> s = Schema(
...     "shop",
...     1,
...     Customer,
...     Order,
...     indexes=[Index("customer_by_name", Customer, ["name"])],
...     profiles=[Profile("app", ["get Customer/{id}/**"], service="app")],
... )
>>> "aggregate Customer" in s.olv() and "child Order" in s.olv()
True
```

#### `Schema.olv`

```python
def olv() -> str
```

The schema as ``.olv`` text, in the canonical layout.

Raises `SchemaError` if a class is not marked with ``@aggregate`` or ``@child``,
or if a ``@child`` class names a parent that is not among the schema's classes.

#### `Schema.write`

```python
def write(path: str) -> None
```

Write the ``.olv`` schema text produced by `olv` to ``path`` (UTF-8).

#### `Schema.plan`

```python
def plan(deployed: str, *, oliviadb: str | None=None, label: str | None=None) -> tuple[int, str]
```

``oliviadb schema plan`` of this schema against a deployed file or store: (exit code, text).

#### `Schema.deploy_dev`

```python
def deploy_dev(target: str, *, deployed: str | None=None, oliviadb: str | None=None) -> bool
```

DEV ONLY. Writes this schema to ``target`` (the file a development server names as its
schema) when ``OLIVIADB_DEV_AUTO_DEPLOY=1`` is set and the plan against the file already
there (or ``deployed``) has no breaking change; raises ``DeployRefused`` otherwise.
Returns whether it wrote. Production deploys through plan and a reviewed deploy.

## Module `oliviadb.testing`

An OliviaDB server in a Docker container for tests, with the standard library and the ``docker``
command only (no dependency is added to the client).

    from oliviadb.testing import OliviaDbContainer

    with OliviaDbContainer("ghcr.io/oliviadb/oliviadb:0.7.1", schema="ledger.olv") as db:
        db.add_key("teller")
        db.add_key("support", attrs={"branch": "B1"})
        http = db.http("teller")             # OliviaDbClient
        native = db.connect("teller")        # NativeClient
        db.restart_with("ledger-v2.olv")     # same ports, keys and data
        db.cli("schema", "check", "/data/schema.olv")

Keys are given before ``start()`` (the ``with`` block starts the container on the first use of a
key: call ``add_key`` before ``db.start()`` or use ``keys=``). The server runs the image's
``oliviadb-server`` with a certificate made at the first start (trusted by the clients this module
returns), the network API and the native protocol on ports that stay the same across a restart.

Host ports and the Docker name: ``ports=(http, native)`` publishes the two ports on those host ports,
``port_range=(from, to)`` picks both at random from ``from`` to ``to`` (both bounds included,
instead of 20000-29999), and
``name="ledger-it-1"`` is ``docker create --name``, for a CI that assigns ports or names.

No Docker: ``OliviaDbServer`` runs the ``oliviadb-server`` binary as a process in its ephemeral mode (below).

pytest: ``oliviadb.pytest_plugin`` (registered with pytest when the package is installed) gives the
session fixtures ``oliviadb_container`` (an ``OliviaDbContainer`` of the image in ``OLIVIADB_IMAGE``;
the test is skipped without it) and ``oliviadb_server`` (an ``OliviaDbServer``, no Docker; skipped when
the binary is missing). Override ``oliviadb_container_options`` or ``oliviadb_server_options`` (session
fixtures returning a dict of constructor arguments) to give a schema, ``name`` or ``port_range`` (and, for the
container, ``keys``; ``OliviaDbServer`` has one key, ``principal=`` and ``profiles=`` set it)::

    @pytest.fixture(scope="session")
    def oliviadb_container_options():
        return {"schema": "ledger.olv", "keys": {"teller": {}}}

The async clients: ``await db.connect_async(...)`` is the asyncio native client of ``connect``.

### `oliviadb.testing.ndjson_operations`

```python
def ndjson_operations(text: str) -> list[tuple[int, dict[str, Any]]]
```

The operations of an NDJSON fixture with their line numbers: one JSON object per line;
blank lines and lines that start with ``#`` are skipped.

### `oliviadb.testing.load_ndjson`

```python
def load_ndjson(client: OliviaDbClient, fixture: str | os.PathLike[str], *, batch_size: int=BATCH_SIZE) -> int
```

Seeds an NDJSON fixture (a path, or the text itself when it holds a newline or starts with
``{``) through ``POST /v1/txn``, one atomic transaction per run of at most ``batch_size``
operations (the default is the server's default ``txn scope cross`` bound, so the data passes the
schema's checks and the profile's grants as production writes do). Under ``txn scope aggregate``
a transaction may write one aggregate record only: a batch of several roots is refused (403,
nothing applied) and is then sent as one transaction for each run of the same root. A refused
transaction applies none of its operations and raises ``RuntimeError`` naming its first line.
Returns the number of operations applied.

### `oliviadb.testing.OliviaDbContainer`

```python
class OliviaDbContainer
```

An OliviaDB server running in a Docker container for integration tests.

Add at least one API key with `add_key` (or ``keys=``) before calling `start` or
entering a ``with`` block. Exposes `http`, `connect`, `connect_async`,
`fresh_tenant`, `restart_with`, and `cli`.

#### `OliviaDbContainer.add_key`

```python
def add_key(principal: str, *, attrs: Mapping[str, str] | None=None, tenant: str | None=None, scopes: Sequence[str]=('read', 'write'), profiles: Sequence[str] | None=None) -> str
```

A random key for a principal (of the container's tenant unless ``tenant`` says another);
returns it. Keys are part of the configuration: give them before ``start()``. ``scopes`` are the
key's scopes (``read``, ``write``, ``admin``; the configuration member ``scopes`` of 0.6);
``profiles`` is the deprecated name of the same argument (0.5 and older servers).

#### `OliviaDbContainer.jwt_attr_claims`

```python
def jwt_attr_claims(*names: str) -> None
```

Attribute names the test JWT issuer forwards to the server's row predicates for
``fresh_tenant`` sessions (the attributes of ``add_key`` are included).

#### `OliviaDbContainer.key`

```python
def key(principal: str) -> str
```

Return the generated API key secret for ``principal``. Raises ``KeyError`` if unknown.

#### `OliviaDbContainer.start`

```python
def start() -> OliviaDbContainer
```

Create and start the container, wait until ``/readyz`` responds 200, and copy out the
generated TLS certificate. Raises ``RuntimeError`` if no keys were added or startup fails.

#### `OliviaDbContainer.restart_with`

```python
def restart_with(schema: str | os.PathLike[str] | None=None) -> OliviaDbContainer
```

Stop the server, replace the schema (``None``: read the same file again) and start it on
the same data directory, ports and keys; returns when it is ready.

#### `OliviaDbContainer.stop`

```python
def stop() -> None
```

Remove the container, its anonymous volumes, and the temporary certificate directory.
Safe to call more than once.

#### `OliviaDbContainer.ca_file`

```python
ca_file: str  # property
```

The server's certificate (PEM), the trust anchor of ``http()`` and ``connect()``.

#### `OliviaDbContainer.http_url`

```python
http_url: str  # property
```

Base HTTPS URL of the container's network API (``https://localhost:<port>``).

#### `OliviaDbContainer.native_port`

```python
native_port: int  # property
```

Host TCP port mapped to the container's native TLS listener.

#### `OliviaDbContainer.http`

```python
def http(principal: str, **options: Any) -> OliviaDbClient
```

Create an `OliviaDbClient` authenticated as ``principal`` and trusting the
container's TLS certificate.

#### `OliviaDbContainer.connect`

```python
def connect(principal: str) -> NativeClient
```

Open a TLS `NativeClient` authenticated as ``principal``.

#### `OliviaDbContainer.connect_async`

```python
async def connect_async(principal: str) -> AsyncNativeClient
```

The asyncio native client of ``connect`` (await it inside the running loop; wrap it in
``AsyncDb.native(...)`` for typed requests). ``await client.aclose()`` ends it.

#### `OliviaDbContainer.load_ndjson`

```python
def load_ndjson(principal: str, fixture: str | os.PathLike[str], *, batch_size: int=BATCH_SIZE) -> int
```

Seeds an NDJSON fixture as ``principal`` (see ``load_ndjson``); returns the operations applied.

#### `OliviaDbContainer.fresh_tenant`

```python
def fresh_tenant(principal: str, *, attrs: Mapping[str, str] | None=None, profiles: Sequence[str]=('read', 'memory')) -> TenantSession
```

A session of a brand-new tenant (``test-1``, ``test-2``, ...) for one test, without a new
key in the configuration or a restart: a bearer JWT signed by the container's own test key
(the server trusts it through its ``jwt`` configuration). Attribute names beyond those of
``add_key`` must be declared with ``jwt_attr_claims`` before ``start()``.

#### `OliviaDbContainer.tenant_session`

```python
def tenant_session(tenant: str, principal: str, *, attrs: Mapping[str, str] | None=None, profiles: Sequence[str]=('read', 'memory')) -> TenantSession
```

A session of a named tenant (a bearer JWT; see ``fresh_tenant``).

#### `OliviaDbContainer.cli`

```python
def cli(*args: str) -> subprocess.CompletedProcess[str]
```

Run ``oliviadb ARGS...`` in the container (the result has returncode, stdout, stderr).

#### `OliviaDbContainer.logs`

```python
def logs() -> str
```

Return the last 50 lines of container stdout and stderr, or ``""`` when not started.

### `oliviadb.testing.TenantSession`

```python
class TenantSession
```

A tenant of its own, authenticated by a bearer JWT of the container's test issuer.

#### `TenantSession.http`

```python
def http(**options: Any) -> OliviaDbClient
```

Create an `OliviaDbClient` authenticated with this tenant session's bearer JWT.

#### `TenantSession.connect`

```python
def connect() -> NativeClient
```

Open a TLS `NativeClient` authenticated with this tenant session's bearer JWT.

#### `TenantSession.connect_async`

```python
async def connect_async() -> AsyncNativeClient
```

The asyncio native client of ``connect``.

#### `TenantSession.load_ndjson`

```python
def load_ndjson(fixture: str | os.PathLike[str], *, batch_size: int=BATCH_SIZE) -> int
```

Seeds an NDJSON fixture into this tenant (see ``load_ndjson``).

### `oliviadb.testing.OliviaDbServer`

```python
class OliviaDbServer
```

An ``oliviadb-server`` process in its ephemeral mode, for tests on a machine without Docker or where
the Docker daemon is the slow part (OliviaDB/oliviadb#119): the store is a temporary directory (nothing
is synced), the server is ready in a fraction of a second, and ``stop()`` (or leaving the ``with``
block) stops it and removes the directory. It has the connection side of ``OliviaDbContainer``
(``http()``, ``connect()``, ``ca_file``, ``http_url``, ``native_port``, ``key``) for one tenant
(``test``) and one principal (``principal=``, default ``tester``; for a typed schema, the service name its
profile is written for). ``port_range=(from, to)`` picks both ports at random from ``from`` to ``to``, both
included (a range of two ports is enough; the container's range is ``[from, to)``). The binary is the
``binary=`` file or the environment variable ``OLIVIADB_SERVER_BIN``; ``openssl`` on the path makes the
test certificate. ``scopes=`` are the key's scopes (default ``read``, ``write``); ``ready_timeout=`` (seconds,
default 20) is how long ``start()`` waits for the ports.


```pycon
>>> # Start an ephemeral local server process for integration tests:
>>> srv = OliviaDbServer(port_range=(21100, 21200))
>>> isinstance(srv, OliviaDbServer)
True
```

#### `OliviaDbServer.start`

```python
def start() -> OliviaDbServer
```

Generate a self-signed TLS certificate, start the ephemeral server subprocess, and wait
until both HTTP and native ports accept connections. Raises ``RuntimeError`` on failure.

#### `OliviaDbServer.stop`

```python
def stop() -> None
```

Stops the server and removes its directory; safe to call twice.

#### `OliviaDbServer.key`

```python
key: str  # property
```

The API key of the principal.

#### `OliviaDbServer.ca_file`

```python
ca_file: str  # property
```

The server's certificate (PEM), the trust anchor of ``http()`` and ``connect()``.

#### `OliviaDbServer.http_url`

```python
http_url: str  # property
```

Base HTTPS URL of the server's network API (``https://localhost:<port>``).

#### `OliviaDbServer.native_port`

```python
native_port: int  # property
```

TCP port of the server's native TLS listener.

#### `OliviaDbServer.http`

```python
def http(**options: Any) -> OliviaDbClient
```

Create an `OliviaDbClient` connected to this server and trusting its certificate.

#### `OliviaDbServer.connect`

```python
def connect() -> NativeClient
```

Open a TLS `NativeClient` connected to this server.

#### `OliviaDbServer.connect_async`

```python
async def connect_async() -> AsyncNativeClient
```

The asyncio native client of ``connect`` (await it inside the running loop).

## Module `oliviadb.txnid`

Transaction handles (spec ``native-protocol.md`` 4.15, capability ``txn.id``): one string a write can
be asked about, ``base64url(0x01 | 16 random bytes | route)`` without padding.

### `oliviadb.txnid.new_txn_id`

```python
def new_txn_id(*paths: Any) -> str
```

A fresh transaction handle, to store before the write is sent (``txn_id=``). ``paths``: the typed
paths (or path texts) the write is about, in the order of its operations; the first one with a literal
type and key is the handle's route.


```pycon
>>> handle = new_txn_id("Customer/C1")
>>> len(handle) > 20
True
```

### `oliviadb.txnid.txn_route`

```python
def txn_route(paths: Iterable[Any]) -> str
```

``/TYPE/KEY`` of the first path whose first two segments are written literally (not empty, no
``+``, ``$`` or ``*``) and give at most 2048 bytes; empty when there is none.


```pycon
>>> txn_route(["Customer/C1/Account/A1"])
'/Customer/C1'
```

### `oliviadb.txnid.is_write`

```python
def is_write(method: str, path: str) -> bool
```

Whether a request of the HTTP API writes nodes: ``POST /v1/txn`` or a write of one node.


```pycon
>>> is_write("POST", "/v1/txn")
True
>>> is_write("GET", "/v1/aggregates/Customer/C1")
False
```

### `oliviadb.txnid.op_paths`

```python
def op_paths(body: Mapping[str, Any] | None) -> list[str]
```

The paths of a transaction's operations, in request order.


```pycon
>>> op_paths({"ops": [{"op": "insert", "path": "Customer/C1"}]})
['Customer/C1']
```

## Module `oliviadb.v2`

The 0.6 typed facade, "v2" (design ``sdk-0.6``, section 17.2): additive, beside the frozen v1
surface of ``oliviadb.dsl``. Code that ``oliviadb codegen --api 2 --lang python`` writes imports
from here. It mirrors the Rust SDK's ``oliviadb::v2``: ``Version``, exact decimals, key text, the
retry controller, ``Reported``, and the wire forms of generated read, draft and patch types.

### `oliviadb.v2.V2Error`

```python
class V2Error(Exception)
```

A value did not decode, or may not be encoded; the text names the field and why.


```pycon
>>> try:
...     Version.parse("not-a-version")
... except V2Error as e:
...     bool(str(e))
True
```

### `oliviadb.v2.InvalidCursorError`

```python
class InvalidCursorError(InvalidRequestError, V2Error, ValueError)
```

A page cursor that is not one, or is of another listing: an invalid request (status 400).
It is a ``V2Error`` and a ``ValueError``, so handlers of those keep working.

### `oliviadb.v2.Version`

```python
class Version
```

A commit's read snapshot: an unsigned 64-bit value, opaque, no default, read losslessly.

Canonical decimal text, strict equality, unsigned order. It has no ``__int__``: a version is
not a number to compute with.

#### `Version.parse`

```python
@classmethod
def parse(text: str) -> Version
```

Canonical unsigned decimal text: digits only, no leading zero (except ``0``), at most 2**64 - 1.


```pycon
>>> str(Version.parse("42"))
'42'
```

#### `Version.from_json`

```python
@classmethod
def from_json(v: object) -> Version
```

A version of a parsed JSON answer: text, or an integer (``json.loads`` keeps integers exact).

A float, a bool and a negative number are refused: they may have been rounded.


```pycon
>>> str(Version.from_json(42))
'42'
>>> str(Version.member({"version": "9007199254740993"}, "version"))
'9007199254740993'
```

#### `Version.member`

```python
@classmethod
def member(obj: Mapping[str, Any], name: str) -> Version
```

The version member ``name`` of a parsed object; a missing one is an error, never 0.

### `oliviadb.v2.loads`

```python
def loads(text: str) -> Any
```

``json.loads`` for a v2 call: integers stay exact; ``Version`` refuses a float.

### `oliviadb.v2.dec_parse`

```python
def dec_parse(text: str) -> decimal.Decimal
```

``[-]digits[.digits]``, at most 63 digits; a float is refused, ``-0.00`` is zero.


```pycon
>>> dec_parse("12.50")
Decimal('12.50')
>>> dec_eq(dec_parse("1.5"), dec_parse("1.50"))
True
>>> dec_rescale(dec_parse("1.005"), 2, "half-up")
Decimal('1.01')
```

### `oliviadb.v2.dec_add`

```python
def dec_add(a: decimal.Decimal, b: decimal.Decimal) -> decimal.Decimal
```

Add two exact decimals, checking OliviaDB's digit limit (raises `V2Error` on overflow).


```pycon
>>> dec_add(dec_parse("1.25"), dec_parse("2.75"))
Decimal('4.00')
```

### `oliviadb.v2.dec_sub`

```python
def dec_sub(a: decimal.Decimal, b: decimal.Decimal) -> decimal.Decimal
```

Subtract ``b`` from ``a`` with exact decimal arithmetic (raises `V2Error` on overflow).


```pycon
>>> dec_sub(dec_parse("5.00"), dec_parse("1.25"))
Decimal('3.75')
```

### `oliviadb.v2.dec_mul`

```python
def dec_mul(a: decimal.Decimal, b: decimal.Decimal) -> decimal.Decimal
```

Multiply two exact decimals (raises `V2Error` on overflow).


```pycon
>>> dec_mul(dec_parse("2.5"), dec_parse("4"))
Decimal('10.0')
```

### `oliviadb.v2.dec_neg`

```python
def dec_neg(a: decimal.Decimal) -> decimal.Decimal
```

Negate an exact decimal, keeping zero unsigned (``0``, never ``-0``).


```pycon
>>> dec_neg(dec_parse("3.50"))
Decimal('-3.50')
```

### `oliviadb.v2.dec_rescale`

```python
def dec_rescale(a: decimal.Decimal, scale: int, mode: Rounding) -> decimal.Decimal
```

The same value at ``scale``. Raising it is exact; lowering it needs a mode (``exact`` drops no digit).

### `oliviadb.v2.dec_eq`

```python
def dec_eq(a: decimal.Decimal, b: decimal.Decimal) -> bool
```

Numeric equality: ``1.0`` and ``1.00`` are equal (and hash equal).

### `oliviadb.v2.encode_key_part`

```python
def encode_key_part(part: str) -> str
```

UTF-8 percent-encoded once, upper-case hex; everything but the unreserved set (``~`` too).


```pycon
>>> encode_key_part("a/b,c")
'a%2Fb%2Cc'
>>> decode_key_part("a%2Fb%2Cc")
'a/b,c'
>>> parse_key(encode_key([["A/1", "2"]]))
[['A/1', '2']]
```

### `oliviadb.v2.decode_key_part`

```python
def decode_key_part(text: str) -> str
```

The inverse of ``encode_key_part``; refuses anything the encoder would not have written.

### `oliviadb.v2.encode_key`

```python
def encode_key(levels: Sequence[Sequence[str]]) -> str
```

Levels of parts to text: parts joined by ``,``, levels by ``/``.

### `oliviadb.v2.parse_key`

```python
def parse_key(text: str) -> list[list[str]]
```

Text to levels of parts; the inverse of ``encode_key``.

### `oliviadb.v2.RetryBudget`

```python
class RetryBudget
```

Send budget of one logical call. The default is one send and no wait.

#### `RetryBudget.background`

```python
@staticmethod
def background() -> RetryBudget
```

The explicit opt-in preset for background work: 15 s, at most 5 sends.

### `oliviadb.v2.Attempt`

```python
class Attempt
```

Permission to send once. Only the controller makes one; a transport takes it before any I/O.

### `oliviadb.v2.AttemptFailed`

```python
class AttemptFailed(Exception, Generic[E])
```

What a transport raises when an attempt fails.

``kind``: ``unsent`` (nothing was written), ``refused`` (429 or 503 marked retryable;
``retry_after_s`` from the body), ``lost`` (bytes may have reached the server, no reply), or
``failed`` (definite, not retried).

### `oliviadb.v2.RetryError`

```python
class RetryError(Exception, Generic[E])
```

What the controller ends with: ``outcome-unknown``, ``rate-limited``, ``exhausted`` or ``failed``.

### `oliviadb.v2.RetryStats`

```python
class RetryStats
```

Counters recorded by `retry` and `retry_async`: total ``sends``, ``retries``
performed, and total ``waited_s`` in seconds.

### `oliviadb.v2.Clock`

```python
class Clock
```

Monotonic time and sleep abstraction used by `retry` and `retry_async`.

Subclass in tests to run retry logic without real wall-clock waits.

#### `Clock.now`

```python
def now() -> float
```

Current monotonic time in seconds.

#### `Clock.sleep`

```python
def sleep(s: float) -> None
```

Sleep synchronously for ``s`` seconds.

#### `Clock.asleep`

```python
async def asleep(s: float) -> None
```

Sleep asynchronously for ``s`` seconds.

### `oliviadb.v2.run_retry`

```python
def run_retry(kind: Literal['read', 'write'], budget: RetryBudget, f: Callable[[Attempt], T], *, clock: Clock | None=None, observe: Callable[[int, float], None] | None=None, stats: RetryStats | None=None) -> T
```

Runs ``f`` under ``budget``; ``f`` spends the ``Attempt`` on exactly one send and raises ``AttemptFailed``.

### `oliviadb.v2.run_retry_async`

```python
async def run_retry_async(kind: Literal['read', 'write'], budget: RetryBudget, f: Callable[[Attempt], Awaitable[T]], *, clock: Clock | None=None, observe: Callable[[int, float], None] | None=None, stats: RetryStats | None=None) -> T
```

``run_retry`` for coroutines.

### `oliviadb.v2.Value`

```python
class Value(Generic[T])
```

The server reported it and it decoded.

### `oliviadb.v2.Omitted`

```python
class Omitted
```

The answer carried no per-operation results (``results_omitted``): the commit is applied.

### `oliviadb.v2.Undecodable`

```python
class Undecodable
```

The server reported it and the SDK could not decode it.

### `oliviadb.v2.Unreported`

```python
class Unreported
```

The protocol does not report it for this operation.

### `oliviadb.v2.reported_value`

```python
def reported_value(r: Reported[T]) -> T | None
```

The value, or ``None`` for the three cases that hold none.

### `oliviadb.v2.Codec`

```python
class Codec(Generic[T])
```

A decoder reads a JSON value, an encoder makes one.


```pycon
>>> int_codec(32, True).decode("42")
42
>>> int_codec(32, True).encode(42)
42
```

#### `Codec.decode`

```python
def decode(v: Any) -> T
```

Decode wire JSON value ``v`` into ``T``; raises `V2Error` on invalid input.

#### `Codec.encode`

```python
def encode(t: T) -> Any
```

Encode ``t`` into its wire JSON representation; raises `V2Error` if out of range.

### `oliviadb.v2.int_codec`

```python
def int_codec(bits: int, signed: bool) -> Codec[int]
```

Build an exact integer `Codec` for ``bits`` width (``signed=True`` for ``iN``,
``False`` for ``uN``). Encodes values with ``abs(t) >= 2**53`` as decimal strings; raises
`V2Error` when out of range or when decoding a boolean.

### `oliviadb.v2.one_of`

```python
def one_of(members: Sequence[str]) -> Codec[Any]
```

An enum: members by name (generated code annotates the codec with its ``Literal`` type).

### `oliviadb.v2.Masked`

```python
class Masked
```

A value the profile shows masked (``pii masked``, ``mask``): display text the server made.

It is never a value of the plain type and cannot be written back (12).

#### `Masked.display`

```python
def display() -> str
```

Return the masked display string received from the server.


```pycon
>>> Masked("***-1234").display()
'***-1234'
```

#### `Masked.to_json`

```python
def to_json() -> str
```

The text the server sent: ``json.dumps(x, default=Masked.to_json)``.

### `oliviadb.v2.Ref`

```python
class Ref(Generic[T])
```

A reference to a node, as the server wrote it (7.1).

#### `Ref.key`

```python
key: tuple[str, ...]  # property
```

The key parts of the target, decoded, in order across the levels (OliviaDB/oliviadb#344).

### `oliviadb.v2.Set`

```python
class Set(Generic[T])
```

A patch cell that sets the field.

### `oliviadb.v2.Clear`

```python
class Clear
```

A patch cell that clears an optional field.

### `oliviadb.v2.Keep`

```python
class Keep
```

A patch cell that leaves the field.

### `oliviadb.v2.field_of`

```python
def field_of(fields: Mapping[str, Any] | None, name: str, c: Codec[T]) -> T | None
```

The value of ``name`` in the ``fields`` object of a node, decoded; ``None`` when absent or null.

### `oliviadb.v2.required`

```python
def required(fields: Mapping[str, Any] | None, name: str, c: Codec[T]) -> T
```

As ``field_of``, for a field the read must show.

### `oliviadb.v2.FindHit`

```python
class FindHit(Generic[T])
```

One hit: the node the index leads to and the record's root as the profile shows it.

### `oliviadb.v2.FindAnswer`

```python
class FindAnswer(Generic[T])
```

The answer of a ``find``: the index the server chose, the hits, and ``next`` (pass it as
``after`` for the next page; ``None`` after the last).

### `oliviadb.v2.Find`

```python
class Find(Generic[T])
```

One question of a typed ``find``, built by generated v2 code for each index a profile may
use: the node type, the fields asked by and their values (as the text the request carries).
The server chooses the index and refuses (422 ``no-index``) a question no synchronous index
serves. Send ``type_path``, ``by`` and ``key`` with ``NativeClient.find`` (or ``GET
/v1/find``) and give the answer to `answer`.

#### `Find.answer`

```python
def answer(v: Mapping[str, Any]) -> FindAnswer[T]
```

Reads the JSON answer of the request, in either the canonical ``shape=v2`` form
(``items``/``node``) or the deprecated v1 form (``results``/``root``).


```pycon
>>> f = Find("Customer", ("email",), ("ann@example.com",), lambda n: n["key"]["id"])
>>> ans = f.answer({
...     "index": "customer_by_email",
...     "items": [{"path": "Customer/C1", "record": "Customer/C1", "node": {"key": {"id": "C1"}}}],
... })
>>> (ans.index, ans.hits[0].root)
('customer_by_email', 'C1')
```

### `oliviadb.v2.node_path`

```python
def node_path(*keys: Any) -> str
```

The path of the node the keys name, root first: ``Customer/C1/Account/A1``. Each key is a generated
``...Key`` (its ``TPATH`` ends with the level's type name).

### `oliviadb.v2.Cmp`

```python
class Cmp(Generic[T])
```

A comparison in a condition: any of ``eq``, ``ne``, ``gt``, ``ge``, ``lt``, ``le`` (at least one).


```pycon
>>> cond_value(Cmp(ge=10, lt=20), int_codec(64, True))
{'ge': 10, 'lt': 20}
```

### `oliviadb.v2.cond_value`

```python
def cond_value(x: Any, c: Codec[Any]) -> Any
```

A condition member on the wire: a value (equal) or the comparisons of a `Cmp`, encoded.

### `oliviadb.v2.cond`

```python
def cond(obj: Any, name: str | None=None) -> Condition
```

The condition of a generated ``...Cond`` object (``AccountCond(status="open")``), with a name.

### `oliviadb.v2.Condition`

```python
class Condition
```

One condition of ``where`` or ``after`` (4.11): the node's field values (a value, or a comparison
``{"ge": 0}``, as in a listing's ``where``), with a name a refusal reports as ``condition_name``.

#### `Condition.wire`

```python
def wire() -> dict[str, Any]
```

Serialize this condition to the server's JSON wire dictionary.


```pycon
>>> Condition({"count": {"ge": 1}}, name="positive").wire()
{'name': 'positive', 'cond': {'count': {'ge': 1}}}
```

### `oliviadb.v2.Versioned`

```python
class Versioned(Generic[T])
```

A node and the version it was read at; ``if_version`` of a write takes it.

### `oliviadb.v2.Result`

```python
class Result
```

What one operation of a write did.

#### `Result.outcome`

```python
outcome: Outcome  # property
```

What happened to the node (``sdk-dsl.md`` 3.10).

#### `Result.node_key`

```python
def node_key(key: type[_K]) -> _K
```

The node's key as the generated key class ``key`` (``sdk-dsl.md`` 3.10): its own key parts, also
the one the server assigned, and a twin's identity. ``V2Error`` for a node of another type.

### `oliviadb.v2.Written`

```python
class Written
```

A write's answer: the version it was committed at, one result per operation, and ``replayed``
(a transaction sent under an idempotency key that answered the stored result).

#### `Written.from_wire`

```python
@staticmethod
def from_wire(v: Mapping[str, Any]) -> Written
```

Decode a commit response dictionary into a `Written`.

Raises `V2Error` when ``version`` is missing or invalid.


```pycon
>>> w = Written.from_wire({"version": "10", "results": [{"op": "insert", "path": "Shelf/S1"}]})
>>> (str(w.version), w.results[0].path)
('10', 'Shelf/S1')
```

#### `Written.get`

```python
def get(h: Handle[T]) -> T
```

The node an operation answered (``returning``), as the generated read class the handle names.

### `oliviadb.v2.Bound`

```python
class Bound
```

A value ``Txn.update_as`` bound to a name; ``value_in`` reads it from the answer.

#### `Bound.value_in`

```python
def value_in(w: Written) -> Any
```

The new value of the field, as the server sent it.

### `oliviadb.v2.Handle`

```python
class Handle(Generic[T])
```

An operation of a transaction whose ``returning`` values are read as ``T`` after the commit:
``w.get(handle)``.

### `oliviadb.v2.WrittenReturning`

```python
class WrittenReturning(Generic[T])
```

A write that asked for ``returning``: the answer and the node as typed read.

### `oliviadb.v2.node_key_of`

```python
def node_key_of(key: type[_K], path: str | None) -> _K
```

``key``, a generated key class, read from a node's ``path``, whose types must be the class's.

### `oliviadb.v2.idempotency_key`

```python
def idempotency_key(scope: enum.Enum, value: str) -> str
```

A key of a transaction that is sent again safely (OliviaDB/oliviadb#322): the operation it is for (an enum
member, ``LedgerOp.POST``) and the value that tells one such operation from another. The wire key is ``post:r1``
in every SDK: the member's name in lower case without underscores, ``:``, the value.


```pycon
>>> import enum
>>> class Op(enum.Enum):
...     POST_ENTRY = "post"
>>> idempotency_key(Op.POST_ENTRY, "r1")
'postentry:r1'
```

### `oliviadb.v2.CanInsert`

```python
class CanInsert
```

What a profile grants on a node type (``spec/sdk-dsl.md`` 3): the generated key classes derive from these
and the write calls ask for them on the last key, so a write the profile does not grant does not type-check.
They are for the type checker only: nothing is sent, and the server decides every write.

### `oliviadb.v2.CanUpdate`

```python
class CanUpdate
```

A key of a node type the code may update.

### `oliviadb.v2.CanDelete`

```python
class CanDelete
```

A key of a node type the code may delete, with what is under the node.

### `oliviadb.v2.CanPut`

```python
class CanPut
```

A key of a node type the code may ``put``: insert it and update every field a new node sets.

### `oliviadb.v2.Txn`

```python
class Txn
```

The operations of one transaction. ``insert``, ``update`` and ``delete`` add one each; an update with
``returning`` gives a `Handle` that ``Written.get`` turns into the typed read after the commit.

#### `Txn.peek`

```python
def peek(read: Any, *keys: Any) -> Versioned[Any]
```

Read a node now, with its version. The read is **not part of the transaction**: the commit does
not depend on it unless the version is given to `unchanged_since` or ``if_version``. For a
read the commit checks use `read`.

#### `Txn.read`

```python
def read(read: Any, *keys: Any) -> Versioned[Any]
```

`peek` whose node is part of the transaction: the commit fails with a 412 when the node
changed after this read (spec ``sdk-dsl.md`` 3), and ``Db.run_txn`` then runs the function again.
What is under the node is not covered: `unchanged_since_aggregate` covers it.

#### `Txn.peek_async`

```python
async def peek_async(read: Any, *keys: Any) -> Versioned[Any]
```

`peek`, awaited: inside the ``async def`` of `AsyncDb.transaction`.

#### `Txn.read_async`

```python
async def read_async(read: Any, *keys: Any) -> Versioned[Any]
```

`read`, awaited.

#### `Txn.update_checked_async`

```python
async def update_checked_async(read: Any, f: Callable[[Any], Any], *keys: Unpack[tuple[Unpack[tuple[Any, ...]], CanUpdate]]) -> None
```

`update_checked`, awaited; ``f`` is a plain function.

#### `Txn.unchanged_since`

```python
def unchanged_since(*keys: Any, version: Version) -> None
```

The transaction applies only if the node is as it was at ``version`` (412 otherwise).

#### `Txn.unchanged_since_aggregate`

```python
def unchanged_since_aggregate(*keys: Any, version: Version) -> None
```

The transaction applies only if the node **and everything under it** is as it was at
``version``: a child added, changed or removed since is a change (412). The server refuses it
under a profile with ``rows`` rules in the aggregate and above 100,000 nodes.

#### `Txn.update_checked`

```python
def update_checked(read: Any, f: Callable[[Any], Any], *keys: Unpack[tuple[Unpack[tuple[Any, ...]], CanUpdate]]) -> None
```

Read the node, give its model to ``f``, and write the patch ``f`` returns on the condition that
the node is unchanged since the read (a 412 makes ``Db.run_txn`` run the transaction again).
``None`` writes nothing, and the transaction still depends on the read.

#### `Txn.last_step`

```python
def last_step() -> int
```

The number of the step just made: the place of its result in ``Written.results``.

#### `Txn.check`

```python
def check(*keys: Any, where: _Cond) -> None
```

A precondition on field values: the transaction fails with 412 (and ``Db.run_txn`` does not run it
again, it would fail again) when a field differs. Changes of other fields do not count.

#### `Txn.update_as`

```python
def update_as(patch: Any, name: str, field: str, *keys: Unpack[tuple[Unpack[tuple[Any, ...]], CanUpdate]]) -> Bound
```

An update whose ``add`` of ``field`` (the wire name) is bound to ``name`` (letters, digits, ``_``):
a later `insert_bound` of this transaction uses the new value as its key, without a read.

#### `Txn.insert_bound`

```python
def insert_bound(draft: Any, bound: Bound, key: type[CanInsert], *parents: Any) -> None
```

``draft`` as a new node whose last key part (one integer or decimal) is the value ``bound`` by
`update_as` earlier in this transaction. ``key`` and ``parents`` as for `insert_auto`.

#### `Txn.insert`

```python
def insert(draft: Any, *keys: Unpack[tuple[Unpack[tuple[Any, ...]], CanInsert]], returning: Any=None) -> Handle[Any] | None
```

``draft`` at the node ``keys`` name (the last key is the new node's). ``returning`` is the generated
read class to get the node back as (see `update`).

#### `Txn.insert_auto`

```python
def insert_auto(draft: Any, key: type[CanInsert], *parents: Any, returning: Any=None) -> Handle[Any] | None
```

``draft`` as a new node of the type whose last key part the server assigns (``auto per_parent``):
``key`` is the generated key *class* of the type (``AccountKey``), ``parents`` the keys of the levels
above it, root first. The node's key is in the answer's path: ``returning`` reads it back as the typed
read, with that key.

#### `Txn.put`

```python
def put(draft: Any, *keys: Unpack[tuple[Unpack[tuple[Any, ...]], CanPut]], where: Sequence[Condition] | None=None, require: Sequence[DeclaredCondition] | None=None, after: Sequence[Condition] | None=None, if_version: Version | None=None, aggregate: bool=False, returning: Any=None) -> Handle[Any] | None
```

``draft`` as the node ``keys`` name, updating it when it is there and inserting it when it is not
(``put``, native-protocol.md 4.11). The answer's op says which.

#### `Txn.update`

```python
def update(patch: Any, *keys: Unpack[tuple[Unpack[tuple[Any, ...]], CanUpdate]], where: Sequence[Condition] | None=None, require: Sequence[DeclaredCondition] | None=None, after: Sequence[Condition] | None=None, if_version: Version | None=None, aggregate: bool=False, returning: Any=None) -> Handle[Any] | None
```

``patch`` on the node ``keys`` name. ``returning`` is the generated read class to get the node back
as (``Customer``) or ``True``/field names for the raw values in ``Written.results``.

#### `Txn.delete`

```python
def delete(*keys: Unpack[tuple[Unpack[tuple[Any, ...]], CanDelete]], where: Sequence[Condition] | None=None, require: Sequence[DeclaredCondition] | None=None, if_version: Version | None=None, aggregate: bool=False, if_exists: bool=False) -> None
```

Queue a delete of the node addressed by ``keys`` in this transaction.

Guards (``where``, ``require``, ``if_version``) fail the transaction with 412 when unmet;
set ``if_exists=True`` to ignore a missing node instead of failing with 404.

### `oliviadb.v2.BatchItem`

```python
class BatchItem(Generic[T])
```

One path of ``Db.get_many``: the node, or this path's own refusal (403 not granted, 404 not there).

### `oliviadb.v2.BatchAnswer`

```python
class BatchAnswer(Generic[T])
```

The answer of ``Db.get_many``: one item per path, in the order asked, read at one version.

### `oliviadb.v2.Scored`

```python
class Scored(Generic[T])
```

One hit of a search, the best first.

### `oliviadb.v2.GroupField`

```python
class GroupField(Generic[R, T])
```

A field of the read type ``R`` that the profile shows as stored: ``Db.group_by`` takes it.

### `oliviadb.v2.OrderField`

```python
class OrderField(GroupField[R, T])
```

A field with an order: ``Db.min`` and ``Db.max`` take it.

### `oliviadb.v2.SumField`

```python
class SumField(OrderField[R, T])
```

An integer or decimal field: ``Db.sum`` and ``Db.avg`` take it.

### `oliviadb.v2.year`

```python
def year(f: GroupField[R, _dt.date] | GroupField[R, _dt.datetime]) -> GroupField[R, _dt.date]
```

The group key ``year(field)``: the value cut to the first day of its year.

### `oliviadb.v2.month`

```python
def month(f: GroupField[R, _dt.date] | GroupField[R, _dt.datetime]) -> GroupField[R, _dt.date]
```

The group key ``month(field)``.

### `oliviadb.v2.day`

```python
def day(f: GroupField[R, _dt.date] | GroupField[R, _dt.datetime]) -> GroupField[R, _dt.date]
```

The group key ``day(field)``.

### `oliviadb.v2.Group`

```python
class Group
```

One group of ``Db.group_by``: the key (field name, or ``month(posted)``, to value; ``None`` for
no value), the number of items and the exact sum of the field given.

### `oliviadb.v2.Cursor`

```python
class Cursor
```

Where a listing goes on: opaque text, to be stored and given back to ``after``.

### `oliviadb.v2.key_bound`

```python
def key_bound(wire: Mapping[str, Any], names: Sequence[str]) -> str
```

The text of a ``from``/``to`` bound: the leading key parts that are given, in the key's order.

### `oliviadb.v2.value_bound`

```python
def value_bound(value: Any) -> str
```

The text of a ``from``/``to`` bound of an index listing: its last part.

### `oliviadb.v2.Listing`

```python
class Listing(Generic[T, B, C])
```

One listing a profile grants, made by the generated ``list_...`` function: the options are methods
that each return a new listing; `Db.list` reads a page, `Db.all` every item.


```pycon
>>> raw = Listing("Shelf", lambda j: j, value_bound, True)
>>> q = raw.from_("A").to("Z").descending().limit(25).as_of(Version.parse("7")).snapshot("required")
>>> (q._from, q._to, q._desc, q._limit)
('A', 'Z', True, 25)
```

#### `Listing.from_`

```python
def from_(bound: B) -> Listing[T, B, C]
```

Starts at these leading key parts (inclusive): the lower end, in either order.

#### `Listing.to`

```python
def to(bound: B) -> Listing[T, B, C]
```

Ends at these leading key parts (inclusive).

#### `Listing.after`

```python
def after(cursor: Cursor) -> Listing[T, B, C]
```

Goes on behind a page's ``cursor``.

#### `Listing.limit`

```python
def limit(n: int) -> Listing[T, B, C]
```

The most items of one page.

#### `Listing.descending`

```python
def descending() -> Listing[T, B, C]
```

Reverse key order.

#### `Listing.where`

```python
def where(condition: C) -> Listing[T, B, C]
```

Only the items the condition holds for (the generated ``...Cond``).

#### `Listing.as_of`

```python
def as_of(version: Version | _dt.datetime) -> Listing[T, B, C]
```

The state at a version or a moment (the profile must say ``as_of allowed``).

#### `Listing.snapshot`

```python
def snapshot(snapshot: Literal['required', 'any']) -> Listing[T, B, C]
```

``"required"``: all pages from one state, or the server's ``ForbiddenError`` (the profile does
not say ``as_of allowed``). ``"any"``: such a profile is read over the data as they change.
Without it a page read is ``"any"`` and a total (`Db.sum`, ...) is ``"required"``.

### `oliviadb.v2.Page`

```python
class Page(Generic[T])
```

One page of a listing.


```pycon
>>> raw = Listing("Shelf", lambda j: j, None, True)
>>> p = Page(items=["a"], cursor=Cursor("tok"), one_state=True, version=Version.parse("1"), listing=raw)
>>> (p.has_more, str(p.cursor))
(True, 'tok')
```

#### `Page.has_more`

```python
has_more: bool  # property
```

``True`` when another page may follow (``cursor is not None``).

### `oliviadb.v2.Include`

```python
class Include(Generic[T, R])
```

A ``ref`` field of the items of a page, made by the generated ``...Include`` classes:
`Db.include` reads the nodes it names.

### `oliviadb.v2.Included`

```python
class Included(Generic[T, R])
```

A page and the nodes a reference field of its items names.

#### `Included.get`

```python
def get(ref: Ref[Any] | None) -> R | None
```

The target a reference names; None when it is unset or in ``failed``.

### `oliviadb.v2.watching`

```python
def watching(levels: Sequence[tuple[str, Any]], reads: Mapping[str, Callable[[Mapping[str, Any]], Any]]) -> Any
```

Used by the generated ``watch_...`` functions: the path of the levels (a level's type name and its key,
None for any node of the level) and the reads of the types a change may be of.

### `oliviadb.v2.Tree`

```python
class Tree(Generic[T])
```

A node and what is under it, read from one state (`Db.get_tree`).

#### `Tree.complete`

```python
complete: bool  # property
```

``True`` when no child listing in this tree was truncated by the server.

#### `Tree.rest`

```python
def rest(listing: Listing[M, B, C]) -> Listing[M, B, C] | None
```

What the tree left out of ``listing`` (a generated ``list_...`` under a node of the tree), as a
listing that starts behind the last node the tree holds; None when the tree holds all of it. It is
read at the tree's state; without ``as_of allowed`` as the data are now, and its page says so.

### `oliviadb.v2.InsertedPart`

```python
class InsertedPart
```

One transaction of ``Db.insert_many``: the rows ``first`` to ``last`` (counted from 0), what became
of them, the version they were committed at, and the error of a part that failed.

### `oliviadb.v2.InsertedMany`

```python
class InsertedMany
```

The answer of ``Db.insert_many``: an outcome per row in the order given, one entry per transaction,
and ``advice`` when a keyed load stopped because a transaction was too large.

#### `InsertedMany.inserted`

```python
inserted: int  # property
```

Number of items successfully inserted across all transactions.

#### `InsertedMany.all_inserted`

```python
all_inserted: bool  # property
```

``True`` when every item in the batch was inserted without error.

### `oliviadb.v2.Db`

```python
class Db
```

Sends version 2 keys, drafts, patches and finds. ``client`` is an ``OliviaDbClient`` (HTTP) or a
``NativeClient``; refusals are the client's ``OliviaDbError`` family.

#### `Db.get`

```python
def get(read: Any, *keys: Any) -> Any
```

The node ``keys`` name, as the generated read class ``read`` shows it (a node the profile's
``get`` does not show fields of raises ``V2Error`` naming the field).

#### `Db.get_versioned`

```python
def get_versioned(read: Any, *keys: Any) -> Versioned[Any]
```

`get` and the version the node was read at: ``if_version`` of a later write refuses
it (412) when the node changed since (spec native-protocol.md 4.11).

#### `Db.get_tree`

```python
def get_tree(read: _Readable[S], *keys: Any, each: int | None=None, as_of: Version | _dt.datetime | None=None) -> Tree[S]
```

The node ``keys`` name with what is under it, as the generated subtree class ``read`` holds it,
from one state (``?tree=true``; the profile must ``get`` the node's ``**``). ``each`` keeps the first
children of every listing under the node; what is left out is in ``Tree.cuts`` (`Tree.rest`).

#### `Db.get_as_of`

```python
def get_as_of(read: Any, as_of: Version | _dt.datetime, *keys: Any) -> Any
```

`get` of the state at a version or a moment (``written.version``, a ``datetime`` with a time
zone): a time reads the newest state at or before it (spec native-protocol.md 4.10; the profile must
say ``as_of allowed``; OliviaDB/oliviadb#325).

#### `Db.list`

```python
def list(listing: Listing[T, Any, Any]) -> Page[T]
```

One page of a listing.

#### `Db.next`

```python
def next(page: Page[T]) -> Page[T] | None
```

The page after ``page``, or None after the last.

#### `Db.all`

```python
def all(listing: Listing[T, Any, Any]) -> Walk[T]
```

Every item of the listing, a page at a time; a page that cannot be read raises. ``one_state``
of the answer says whether everything read came from one state.

#### `Db.count`

```python
def count(listing: Listing[Any, Any, Any]) -> int
```

How many items the listing has.

#### `Db.sum`

```python
def sum(listing: Listing[R, Any, Any], field: SumField[R, T]) -> T | None
```

The exact sum of an integer or decimal field, ``None`` for no value.

#### `Db.avg`

```python
def avg(listing: Listing[R, Any, Any], field: SumField[R, Any], scale: int, rounding: Rounding) -> decimal.Decimal | None
```

The sum divided by the number of values, at ``scale`` places; ``None`` for no value.

#### `Db.min`

```python
def min(listing: Listing[R, Any, Any], field: OrderField[R, T]) -> T | None
```

The least value of a field, ``None`` for no value.

#### `Db.max`

```python
def max(listing: Listing[R, Any, Any], field: OrderField[R, T]) -> T | None
```

The greatest value of a field, ``None`` for no value.

#### `Db.group_by`

```python
def group_by(listing: Listing[R, Any, Any], *keys: GroupField[R, Any], sum: SumField[R, Any] | None=None) -> _List[Group]
```

One group per distinct value of one to four keys (fields, or `year`, `month`,
`day` of one), with its count and, with ``sum``, its exact sum. In the order the server
gave the groups first.

#### `Db.send`

```python
def send(txn: Txn) -> Written
```

Commit the operations of ``txn`` as one transaction.

#### `Db.txn_result`

```python
def txn_result(key: str) -> Written | None
```

The stored result of the transaction sent under the idempotency key ``key``, without
writing (spec ``schema.md`` 6.4): ``None`` when no request with the key has committed, so
sending it is safe; ``ConflictError`` (409 ``in-progress``, retryable) while one is running.
Ask before building a transaction from data you read. Needs a server of 0.7 or later: an
older one is ``NotSupportedError``.

#### `Db.transaction`

```python
def transaction(build: Callable[[Txn], Any], *, idempotency_key: str | None=None, txn_id: str | None=None) -> Written
```

``build`` collects operations on a new `Txn`; they are sent once, as one transaction.

#### `Db.run_txn`

```python
def run_txn(f: Callable[[Txn], Any], *, retries: int | None=None, idempotency_key: str | None=None) -> Written
```

`transaction` that runs ``f`` again after a 412 for a version this run read itself
(``t.read``, ``t.update_checked``, or ``t.peek`` with its version given to ``t.unchanged_since``),
at most ``retries`` times (default 3; 0 runs it once). A stale version the caller gave, or one
read outside ``t``, and a failed ``check`` or condition are raised at once.

``f`` **may run more than once**, each time with a new ``Txn`` (``t.attempt`` is the number of the
run): it must not do anything that cannot be repeated; do that after ``run_txn`` returns.

#### `Db.insert`

```python
def insert(draft: Any, *keys: Unpack[tuple[Unpack[tuple[Any, ...]], CanInsert]], idempotency_key: str | None=None, txn_id: str | None=None, returning: Any=None) -> WrittenReturning[Any] | Written
```

One insert; with ``returning`` a read class the answer is a `WrittenReturning`.

#### `Db.insert_many`

```python
def insert_many(rows: Sequence[tuple[Any, Unpack[tuple[Any, ...]], CanInsert]], *, chunk: int=100, concurrency: int=1, idempotency_key: str | None=None) -> InsertedMany
```

Insert many nodes, each row a draft and the keys of its node: ``db.insert_many(\[(draft,
customer_key, account_key), ...])``. **Not one transaction**: the rows are cut into transactions of
at most ``chunk`` (default 100, at most 1000), each all or none, sent one after another; the first
that fails stops the rest. With ``concurrency`` above 1 that many are in flight, every one is sent
and the order is not kept. For all or nothing use `transaction`.

With ``idempotency_key`` the call can be repeated: the same key, rows and ``chunk`` replay what
committed and run the rest; other rows or another ``chunk`` are a 409 ``idempotency-conflict``. The
rows are then also cut where the root changes, and a transaction the server refuses as too large is
not cut again (``InsertedMany.advice``). Without it a transaction refused for its size or for
writing several aggregates is sent again in smaller ones (spec ``sdk-dsl.md`` 3.9).

#### `Db.insert_many_auto`

```python
def insert_many_auto(drafts: Sequence[Any], key: type[CanInsert], *parents: Any, chunk: int=100, concurrency: int=1, idempotency_key: str | None=None) -> InsertedMany
```

`insert_many` of nodes of one collection whose last key part the server assigns, ``key``
and ``parents`` as for `insert_auto`. Without ``idempotency_key`` a repeat after a failure
stores the committed rows twice.

#### `Db.insert_auto`

```python
def insert_auto(draft: Any, key: type[CanInsert], *parents: Any, idempotency_key: str | None=None, txn_id: str | None=None, returning: Any=None) -> WrittenReturning[Any] | Written
```

One insert of a node whose last key part the server assigns (`Txn.insert_auto`); the new
node's path is ``written.results[0].path`` and, with ``returning``, its key is in the typed read.

#### `Db.put`

```python
def put(draft: Any, *keys: Unpack[tuple[Unpack[tuple[Any, ...]], CanPut]], idempotency_key: str | None=None, txn_id: str | None=None, **guards: Any) -> WrittenReturning[Any] | Written
```

One ``put`` (`Txn.put`).

#### `Db.update`

```python
def update(patch: Any, *keys: Unpack[tuple[Unpack[tuple[Any, ...]], CanUpdate]], idempotency_key: str | None=None, txn_id: str | None=None, **guards: Any) -> WrittenReturning[Any] | Written
```

One update with ``where``, ``after``, ``if_version``, ``aggregate`` and ``returning`` (see
`Txn.update`); with ``returning`` a read class the answer is a `WrittenReturning`.

#### `Db.delete`

```python
def delete(*keys: Unpack[tuple[Unpack[tuple[Any, ...]], CanDelete]], idempotency_key: str | None=None, txn_id: str | None=None, **guards: Any) -> Written
```

Delete the node addressed by ``keys`` in a single-operation transaction (see
`Txn.delete` for guard arguments). Raises `NotFoundError` unless
``if_exists=True``.

#### `Db.outcome`

```python
def outcome(txn_id: str) -> Any
```

What became of the write with this transaction handle (`oliviadb.OliviaDbClient.outcome`).

#### `Db.get_many`

```python
def get_many(read: Any, *nodes: Sequence[Any]) -> BatchAnswer[Any]
```

Several nodes in one request and one snapshot (``POST /v1/aggregates:batchGet``), at most 100: each node is
the keys of its levels, and one that is not there or not granted fails alone.

#### `Db.include`

```python
def include(page: Page[T], include: Include[T, R]) -> Included[T, R]
```

The nodes the field of ``include`` names in the items of ``page``, each read once
(``POST /v1/aggregates:batchGet``, 100 in a request), at the page's version when the profile
says ``as_of allowed`` (spec sdk-dsl 3.7).

#### `Db.changes`

```python
def changes(*paths: Any, from_: str='now', buffer: int | None=None, poll: float | None=None) -> Any
```

The changes under the typed paths (``Watchable``) as they come, over HTTP and the native
protocol (spec ``sdk-dsl.md`` 8): `oliviadb.dsl.Db.watch_stream`, a ``WatchStream`` with
``position``, resumption and ``PositionExpired``.

#### `Db.lookup`

```python
def lookup(read: Any, index: str, *key: str) -> _List[FindHit[Any]]
```

Every hit of an index's key (``GET /v1/lookup/{index}``; the pages are followed to the end): ``key`` has
the text of each key value, not encoded. ``find`` asks by the fields and lets the server choose the index.

#### `Db.search`

```python
def search(read: Any, aggregate: str, query: str, *, limit: int | None=None, budget: int | None=None) -> _List[Scored[Any]]
```

Ranked text search over an aggregate (``POST /v1/search/{aggregate}``): at most ``limit`` roots, within
``budget`` tokens.

#### `Db.vector_search`

```python
def vector_search(read: Any, index: str, near: str | Sequence[float], *, limit: int | None=None) -> _List[Scored[Any]]
```

The nodes of a vector index nearest to a text (the server embeds it with the index's model) or to a vector
(``POST /v1/vector-search/{index}``), at most ``limit`` (the server's default is 10).

#### `Db.find`

```python
def find(f: Find[T], *, limit: int | None=None, after: str | None=None) -> FindAnswer[T]
```

Sends ``f`` (``GET /v1/find/{type}``) and reads the answer: one page, with ``next``.

### `oliviadb.v2.AsyncDb`

```python
class AsyncDb
```

`Db` for ``async`` code: the same names, arguments and results, awaited; ``all`` is an
``async for`` and ``changes`` the asynchronous stream. ``client`` is an ``OliviaDbClient``, a
``NativeClient`` or an asyncio native client (then create the ``AsyncDb`` inside the running
loop). A request runs on a worker thread; over an asyncio native client its bytes travel on the
loop.

**Cancellation.** A cancelled call raises ``CancelledError`` and sends no further request. A
write already sent has an **unknown outcome**: it may be committed. Under an idempotency key
``txn_result(key)`` says whether it is, and the same call again cannot write it twice. Over an
asyncio native client the request in flight is also cancelled on the server; over a blocking
client only the wait is abandoned.

#### `AsyncDb.all`

```python
def all(listing: Listing[T, Any, Any]) -> AsyncWalk[T]
```

`Db.all`, ``async for``: a page at a time, ``one_state`` as there.

#### `AsyncDb.changes`

```python
async def changes(*paths: Any, from_: str='now', buffer: int | None=None, poll: float | None=None) -> AsyncWatchStream[Any]
```

`Db.changes`: returns when the start is fixed; ``async for change in stream``, and
``await stream.aclose()`` or ``async with`` ends it.

#### `AsyncDb.transaction`

```python
async def transaction(build: Callable[[Txn], Any], *, idempotency_key: str | None=None, txn_id: str | None=None) -> Written
```

`Db.transaction`. ``build`` is an ``async def`` taking the transaction (it reads with
``await t.read_async(..)``), or a plain function, which runs on a thread.

#### `AsyncDb.run_txn`

```python
async def run_txn(f: Callable[[Txn], Any], *, retries: int | None=None, idempotency_key: str | None=None) -> Written
```

`Db.run_txn`: ``f`` as for `transaction`. It **may run more than once**.
