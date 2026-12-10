<!-- SPDX-License-Identifier: Apache-2.0 -->
# Proposals: an agent proposes, a person applies

An AI agent is useful when it can say what should change, and risky when it can change it. A
**proposal** is the middle way: the agent submits a set of changes (inserts, updates, deletes,
possibly across several records), OliviaDB stores it with the version of the data the agent
saw, and nothing is written. A person, or a service acting for one, looks at what would change
and approves or rejects it. Approval applies all of it as one transaction, or none of it.

## What it is for

* **Corrections the agent finds.** A support agent notices that a customer's region is wrong
  and proposes the change; a clerk approves it in a screen.
* **Changes that span records.** Moving 30.00 from an account to the ledger touches two
  aggregates; the agent proposes both writes together, and they apply together.
* **Four eyes.** The writes the business must never leave to a model alone stay behind a
  human's decision, recorded in the audit log with who decided and why.

## How it works

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/proposals.svg"

<figcaption>The agent's proposal is stored pending with the version it read; the approver sees
a difference masked by its own profile; approval is one transaction, everything else writes nothing</figcaption>
</figure>

1. **Rights.** An agent's profile has `propose` grants: `propose update Customer/{id}
   fields(region)`. They are not write grants: with them alone the agent cannot change
   anything. A service profile says `approve proposals of advisor`, naming the profiles whose
   proposals it may decide. An agent never approves.
2. **Submit.** The agent sends its operations and a reason. The server checks each one against
   the propose grants and the profile's `txn scope` (one record unless `cross`, then its `max`
   and `on`), tries the whole change set in a transaction that it then drops (every reference,
   unique key and limit is checked), and stores the proposal with the version it read, the
   author, the reason and an expiry (7 days unless the agent asks for less; 30 at most).
3. **Inspect.** The approver lists the proposals waiting for it and opens one. Each operation
   is shown as the difference against the record **now**, as the approver's own profile shows
   records: its masks, its `fields`, its row rules. Where the approver may not read a record,
   it sees that the operation exists and nothing of its values, nor of its path; the keys of the
   records a proposal touches are listed only where the approver's profile grants `get`. A field
   the approver sees masked is listed as changed whatever value was proposed, so the
   difference never tells whether a guess equals the stored value. The answer also says whether
   the proposal would apply now.
4. **Decide.** *Approve* applies the operations in one transaction under the author's propose
   grants, after checking that every node it updates or deletes is exactly as the proposal read
   it. If one changed since, nothing is written, the proposal is marked **stale**, and the
   error names the record (409 `proposal-stale`); the agent proposes again from the new state.
   *Reject* records who and why. The author may *withdraw* a pending proposal.

A proposal ends in one of these states: `approved`, `rejected`, `stale`, `expired`
(nobody decided before it ran out), `withdrawn`, or `erased` (below). Two approvers at once
cannot apply a proposal twice: one wins, the other gets 409 `proposal-decided`.

## Start

Profiles, in the [schema language](schema-language.md#proposals):

<!-- test: schema-proposals/01-approve.olv -->
```text
schema shop version 1

aggregate Customer {
  key id: string(12)
  1 name:   string(80)
  2 region: string(4)
  3 tax_id: string(12)  pii(tax_id)

  child Account [number: string(8)] unique {
    1 balance: decimal(18,2)
  }
}

aggregate Ledger {
  key id: string(8)
  1 total: decimal(18,2)
}

// The agent reads a customer and proposes; it writes nothing itself.
profile advisor for agent "advisor" {
  txn scope cross max 3 records on (Customer, Ledger)
  get Customer/{id}                         fields(name, region)
  propose update Customer/{id}              fields(region)
  propose update Customer/{id}/Account/{n}  fields(balance)
  propose update Ledger/{id}
}

// A person's tool (a service) lists, inspects, approves and rejects them. Its own masks
// apply to what it sees.
profile reviewer for service "review-ui" {
  approve proposals of advisor
  mask Customer.tax_id partial(4)
  get Customer/{id}/**
  get Ledger/{id}
}
```

Two mistakes the check refuses. An agent does not approve:

<!-- test: schema-proposals/02-approve-agent.bad.olv -->
```text
schema shop version 1

aggregate Customer {
  key id: string(12)
  1 region: string(4)
}

profile advisor for agent "advisor" {
  propose update Customer/{id} fields(region)
}

profile second for agent "second" {
  approve proposals of advisor
}
```

<!-- test: schema-proposals/02-approve-agent.bad.err -->
```text
profile second: an agent does not approve proposals; `approve proposals of` is for a service profile
```

And there is nothing to approve of a profile without propose grants:

<!-- test: schema-proposals/03-approve-no-propose.bad.olv -->
```text
schema shop version 1

aggregate Customer {
  key id: string(12)
  1 region: string(4)
}

profile reader for agent "reader" {
  get Customer/{id}
}

profile reviewer for service "review-ui" {
  approve proposals of reader
}
```

<!-- test: schema-proposals/03-approve-no-propose.bad.err -->
```text
profile reviewer: approve proposals of reader: reader has no propose grant
```

The agent proposes (HTTP shown; the same calls are MCP tools and native-protocol requests,
below):

```sh
curl -sS -X POST "$OLIVIADB_URL/v1/proposals" -H "Authorization: Bearer $AGENT_KEY" \
  -d '{"reason": "customer moved to the US",
       "ops": [{"op": "update", "path": "Customer/C1", "fields": {"region": "US"}},
               {"op": "update", "path": "Customer/C1/Account/A", "fields": {"balance": "70.00"}},
               {"op": "update", "path": "Ledger/L1", "fields": {"total": "30.00"}}]}'
# {"id":"pr_...","status":"pending","expires_ms":...,"operations":3,"records":[["Customer","C1"],["Ledger","L1"]],...}
```

The approver looks and decides:

```sh
curl -sS "$OLIVIADB_URL/v1/proposals"            -H "Authorization: Bearer $APPROVER_KEY"   # the queue
curl -sS "$OLIVIADB_URL/v1/proposals/$ID"        -H "Authorization: Bearer $APPROVER_KEY"   # the difference
curl -sS -X POST "$OLIVIADB_URL/v1/proposals/$ID/approve" -H "Authorization: Bearer $APPROVER_KEY" \
  -d '{"reason": "checked with the customer"}'
curl -sS -X POST "$OLIVIADB_URL/v1/proposals/$ID/reject"  -H "Authorization: Bearer $APPROVER_KEY" \
  -d '{"reason": "wrong region"}'
```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add a profile for a support agent that may propose
    changing a customer's region and nothing else, and a profile for a review service that
    approves its proposals and sees tax ids only by their last four characters. Then, with a
    server running, submit a proposal as the agent, inspect it as the reviewer, approve it,
    and check that the region changed. Submit a second one, change the region directly, and
    check that approving the second one is refused as stale and writes nothing.
    ```

## Reference

### Routes

| Route | Who | Does |
|---|---|---|
| `POST /v1/proposals` | a profile with propose grants (scope `oliviadb.memory`) | submit `{"reason", "ops", "expires_in"?}`; `ops` are `insert`, `update`, `delete` as in `POST /v1/txn` (not `put`, not `unchanged`); answers 201 with the pending proposal |
| `GET /v1/proposals` | the author and the approvers (scope `oliviadb.read`) | `status` (`pending` by default, `approved`, `rejected`, `stale`, `expired`, `withdrawn`, `erased`, `all`), `limit` (1 to 1000, 100), `after`; oldest first; `{"proposals", "next"}`, pass `next` as `after` |
| `GET /v1/proposals/{id}` | the same | the proposal, each operation as a difference (`before`, `after`, or per field `changes: {f: {from, to}}`; `hidden` when the viewer's profile does not grant `get`), and `applies` while pending |
| `POST /v1/proposals/{id}/approve` | a profile that approves the author's profile | applies it; `{"reason"}` is a note for the audit log |
| `POST /v1/proposals/{id}/reject` | the same | `{"reason"}` is required |
| `POST /v1/proposals/{id}/withdraw` | the author | takes a pending proposal back |

A caller who is neither the author nor an approver of the author's profile gets 404 for a
proposal: whether it exists is not told. An author who tries to approve gets 403. The
answers are the problem documents of the [network API](network-api.md); the codes of this
feature: 409 `proposal-stale` (a record changed, or no longer fits; the proposal is closed),
409 `proposal-decided` (already approved, rejected, withdrawn, stale, expired or erased),
409 `proposal-expired`, 403 when a grant is missing (the message names `propose`), 413
`txn-too-large` and 403 for the profile's `max` and `on`, 422 for a missing reason.

### What approval checks

Approval applies the operations in order, in one transaction, as the **author's profile with
its propose grants as direct grants**: the same grants, `fields`, row rules (with the
attributes the author had when it submitted) and `txn scope` as at submission, read again
now. A profile changed since can therefore refuse an old proposal (403, the proposal stays
pending for you to reject). Every node an `update` or `delete` names must be exactly as it
was at the version the proposal read (else 412 inside, 409 `proposal-stale` outside); a node an
earlier `insert` of the same proposal made is exempt. An `insert` of a node that has appeared
is a conflict (409), and so is one whose parent is gone (404): all of these make the proposal
stale. What a cascade or a reference rule writes besides is checked by the transaction (it is
serializable) and counts toward the profile's bound, but is not part of the stale check.

### Audit

Each step writes a line to the audit log (`spec/server-limits.md` 7) with the tenant, the
principal and profile that acted, the proposal's id, its author and the author's profile, its
reason and the records: `proposal.submit`, `proposal.approve` (with the commit `version` and
the approver's note), `proposal.reject`, `proposal.withdraw`, `proposal.stale`,
`proposal.erase`. The transaction of an approval that wrote several records has its usual
`txn` line too. Field values are never written to the audit log.

### Personal data and erasure

The values of operations on an aggregate with a `subject` are stored sealed under the
subject's key, as its nodes are. Erasing the subject
(`POST /v1/admin/aggregates/erase`) closes its pending proposals as `erased` with their
operations dropped (the answer counts them as `proposals_closed`), and the values in
decided proposals become unreadable with the key: inspecting one shows the operation with
`"erased": true`. In every proposal that names the subject, decided ones included, the
subject's records, the paths of its operations (which hold the record's key) and the reason,
decision and error texts are removed (the answer counts them as `proposals_scrubbed`). The
audit log keeps what it logged: do not put personal data in a reason.

Erasing needs a confirmation, as `memory_erase_subject` does: the first call answers 202 with
`input_required` (the URL where another principal with the admin profile confirms,
`POST /v1/admin/confirmations/{nonce}`) and a `request_state`; the same request with that
`request_state` erases once it is confirmed.

### MCP, native protocol, SDKs

* **MCP** ([MCP server](mcp.md#proposals)): `proposal_submit`, `proposal_list`,
  `proposal_get`, `proposal_withdraw` are offered to profiles with propose grants;
  `proposal_approve` and `proposal_reject` only to profiles that approve (never to an agent).
  `proposal_list` and `proposal_get` go to both.
* **Native protocol**: route `0x08 PROPOSAL`, `path` after `/v1/proposals`, `params` `method`
  (GET or POST) and the query of a listing; the answer is JSON.
* **SDKs**: `proposal_submit`, `proposals`, `proposal`, `proposal_approve`,
  `proposal_reject`, `proposal_withdraw` in the Rust client (`Client`, and `Native::proposal`),
  and the same names in the Java (`proposalSubmit`...), JavaScript and Python clients
  ([SDKs](sdks.md)).

### Switches

| Switch | Effect |
|---|---|
| `"proposals": false` in the server configuration | the routes answer 404 (`proposals are switched off`) and MCP offers no proposal tool; stored proposals stay, the data and every other route are unchanged |
| no `propose` grant in a profile | the profile cannot submit (403 `has no propose grant`) |
| no `approve proposals of` in any profile | nobody can decide; pending proposals expire |
| `"mcp_data": false` | MCP offers no data tools, proposals included; the routes stay |
| `"cross_txn": false` | refuses a profile with `txn scope cross` at start, so proposals are limited to one record per profile that does not say it |

### Limits

* **Storage.** Proposals are kept in the built-in native store. A server whose native
  aggregates sit in an alternate store (a storage backend supplied through the native store
  interface) answers every `/v1/proposals` route, the native route `0x08` and the MCP
  proposal tools with 501 `not-implemented`, and stores nothing. This is a limit, not a
  switch: use the built-in store, or leave `propose` grants out of the schema on such a server.
* **Mode.** Proposals need `mode enforce`: a proposal is always checked, also under a profile
  in observe mode.
* **Expiry and the queue.** A proposal that was not decided in time reads as `expired` at once
  and cannot be approved. It leaves the pending list immediately; the server closes it in the
  store the next time anybody lists pending proposals (at most 256 per call), so the pending
  index, and with it the cost of a listing, follows the live proposals and not the number
  ever submitted. `GET /v1/proposals?status=expired` still shows it.

Tests: `open/crates/oliviadb-server/tests/proposals.rs`, `mcp_proposals.rs`,
`proposals_config.rs` (the switch through a configuration file), `native_store.rs` (the 501).
