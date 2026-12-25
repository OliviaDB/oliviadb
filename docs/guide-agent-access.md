<!-- SPDX-License-Identifier: Apache-2.0 -->
# Runbook: Give an AI agent access to your data safely

This runbook connects an AI agent to live business records in OliviaDB without giving the agent
direct write rights, full personal data, or visibility into records outside its user's scope.
Every step runs end to end against a real `oliviadb-server` and is checked in CI
(`tools/docs-snippets.py`, group `guide-agent-access`).

## Words used on this page

* **Agent**: a program driven by a language model that calls tools. Here it is `support-agent`.
* **Principal**: the identity the server checks access for. For an agent it is the agent's name;
  for a backend it is a service name such as `app`.
* **Acting user**: the human the agent works for (`user-claire`). The server uses the user's
  attributes (here `branch`) to decide which rows the agent may see, and writes the user's name
  to the audit log.
* **JWT** (JSON Web Token): a signed text token whose parts, called claims, say who is calling.
  The server checks the signature against the identity provider's public keys (a JWKS file).
* **Access profile**: the rules in the `.olv` schema for one principal: which records it may
  read, which fields are hidden or masked, and what it may change.
* **Mask**: a rule that replaces part of a field's value in every answer (`999-88-7766` becomes
  `***7766`).
* **Proposal**: a change an agent asks for but cannot apply. A reviewer approves or rejects it.
* **MCP** (Model Context Protocol): the standard way an agent discovers and calls tools.

## What this setup gives you

AI agents need real customer records to answer questions and suggest updates, but giving an
agent a service API key creates four risks: it can read every customer, leak sensitive fields
into prompts or search results, mutate records on a hallucination, and hide which human user
triggered the call.

OliviaDB handles all four in the database server itself, on every call:

* **MCP built in (`POST /mcp`)**: the agent discovers and calls tools (`aggregate_read`,
  `aggregate_search`, `proposal_submit`, and memory tools) over Streamable HTTP, or locally over
  stdio (`oliviadb-mcp`) for a single developer's memory directory.
* **OAuth 2.1 bearer tokens, including tokens from an RFC 8693 token exchange**: your identity
  provider performs the exchange (OliviaDB has no token endpoint of its own) and hands the agent
  a signed JWT carrying the agent in `act.sub`, the human user in `sub`, scopes in `scope`, and
  user attributes such as `branch`. OliviaDB verifies the token, binds the call to the agent's
  access profile, applies the user's row rules and records the user in the audit log.
* **Access profiles with field masks and row rules**: declared in the `.olv` schema next to the
  data. Rows outside the user's branch answer `404` (indistinguishable from missing records),
  excluded fields never leave the server, and masked fields cannot be read raw, searched, or
  probed with `where` filters.
* **Propose-then-approve writes**: the agent receives `propose` grants instead of write grants.
  It submits a pending proposal with a reason; a reviewer service inspects a masked diff and
  approves or rejects it. Approval applies in one ACID transaction only if the underlying record
  has not changed since submission.
* **Audit log (`audit.jsonl`)**: every MCP call, HTTP call, and proposal lifecycle event is
  written as a JSON line with principal, acting user, tool, paths, and status — never field
  values.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/runbook-agent-access.svg"

<figcaption>An agent presents an RFC 8693 exchanged JWT to <code>POST /mcp</code>. OliviaDB enforces its access profile (row rules, masks, and propose-only grants), routes changes through a service reviewer, and records every step in <code>audit.jsonl</code>.</figcaption>
</figure>

## Prerequisites

You need `oliviadb-server` and `oliviadb` on your `PATH` ([Run the server](run.md)), plus
`curl`, `openssl`, `jq`, and `python3`.

## 1. Write the schema and profiles (`desk.olv`)

What this step does: defines the `Customer` aggregate with personal data and three access
profiles — the core `app` service that owns data, `support_agent` for the AI agent, and
`reviewer` for the human-facing approval service.

<!-- test: guide-agent-access/desk.olv -->
```text
schema desk version 1

aggregate Customer {
  key id: string(12)
  subject id
  name:   string(80)   pii(name)
  tax_id: string(16)   pii(tax_id)
  branch: string(8)
  region: string(4)

  child Note [no: int32] unique {
    summary: string(120)
    memo:    text
  }
}

profile app for service "app" {
  consistency strong
  get    Customer/{id}/**
  list   Customer limit 100
  insert Customer
  insert Customer/{id}/Note
  update Customer/{id} fields(region, branch)
}

profile support_agent for agent "support-agent" {
  consistency strong
  purpose "branch customer support"
  rows Customer where branch = $user.branch
  mask Customer.tax_id partial(4, fixed)
  get    Customer/{id}/** except Customer/Note.memo
  list   Customer limit 50
  search Customer by text budget 1000 tokens
  propose update Customer/{id} fields(region)
}

profile reviewer for service "review-ui" {
  consistency strong
  approve proposals of support_agent
  mask Customer.tax_id partial(4, fixed)
  get Customer/{id}/**
}
```

Every syntax element in `desk.olv`:

* `schema desk version 1`: declares the schema name and version.
* `aggregate Customer { ... }`: defines a root record stored with all its children in one
  ordered key range.
* `key id: string(12)`: the root record's primary key, at most 12 characters.
* `subject id`: marks each `Customer` root as a data subject whose records are sealed under a
  per-subject key (enabling cryptographic erasure).
* `name: string(80) pii(name)` and `tax_id: string(16) pii(tax_id)`: fields, each with a
  name and a type ([field numbers](schemas.md#field-numbers) are kept for you).
  `pii(...)` labels the field as personal data.
* `child Note [no: int32] unique`: a child record under `Customer`, keyed uniquely by integer
  `no` and addressed at `Customer/<id>/Note/<no>`.
* `profile <name> for service|agent "<principal>"`: binds the access rules to the caller's
  principal (`"support-agent"` matches `act.sub` in an exchanged JWT or `"principal"` on an API
  key).
* `rows Customer where branch = $user.branch`: row-level rule evaluated against the caller's
  `branch` attribute (taken from the JWT claim mapped in `jwt.attr_claims`). A caller without
  that attribute sees no rows (fail closed).
* `mask Customer.tax_id partial(4, fixed)`: replaces all characters before the last four with a
  fixed `***` (so the original length is not disclosed). Other mask modes are `redact`, `token`,
  and `partial(N)`.
* `get Customer/{id}/** except Customer/Note.memo`: grants reading a customer and its subtree,
  stripping `Note.memo` before any response leaves the server.
* `propose update Customer/{id} fields(region)`: allows the agent to submit pending proposals
  changing only `region`; it is **not** a write grant.
* `approve proposals of support_agent`: lets the `review-ui` service list, inspect, approve, and
  reject proposals submitted by `support_agent`. Only a `service` or `program` profile may
  declare `approve proposals of`; `oliviadb schema check` refuses it on an `agent` profile.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, write a .olv schema for our customer records with three
    profiles: a service profile that inserts and updates records, an agent profile limited to
    $user.branch with tax_id masked via partial(4, fixed), internal memos excluded with except,
    and propose-only update on region, plus a review service profile with approve proposals of.
    Verify it with oliviadb schema check and oliviadb profile check.
    ```

## 2. Configure OAuth/JWT, audit logging, and start `oliviadb-server`

What this step does: validates `desk.olv`, creates a local TLS certificate, creates a test RSA
signing key and JWKS file (`jwks.json`) to represent your identity provider, starts
`oliviadb-server` with `jwt` and `audit_log` configured, and seeds two customers in two
different branches (`NORTH` and `SOUTH`).

Exact `config.json` keys used for OAuth and auditing (verified in
`open/crates/oliviadb-server/src/config.rs` and `auth.rs`):

| Key | Purpose |
|---|---|
| `jwt.issuer` | Expected `iss` claim of every bearer JWT (exact match). |
| `jwt.audience` | Expected `aud` claim (RFC 8707 resource indicator; must equal or contain this value). |
| `jwt.jwks_file` | Local JWKS JSON file (re-read at most once per second for rotation/revocation). In production you can use `jwt.jwks_url` instead (mutually exclusive with `jwks_file`), with optional `jwks_refresh_s` (default `3600`), `jwks_min_refresh_s` (`30`), `jwks_max_refresh_s` (`86400`), `jwks_max_stale_s` (`86400`), and `jwks_ca_file`. |
| `jwt.tenant_claim` | JWT claim holding the tenant name (default `"oliviadb_tenant"`). A tenant or principal (the token's `sub`, `client_id`, `azp` or `act.sub`) that is empty or holds the control bytes 0 or 1 is refused (401), as is an `api_keys` entry with such a `tenant` or `principal` at start and at reload: storage keys use those bytes as separators. |
| `jwt.teams_claim` | JWT claim holding the principal's teams list (default `"groups"`): a list of strings, or one string for one team. A token whose claim has a type the server does not read (`exp` or `nbf` that is no number, `act` without a string `sub`, a teams claim that is a number) is refused (401), never read as absent. |
| `jwt.memory_view_teams` | The teams an operator with the `memory_audit` scope may state when viewing the memory of a principal that has no API key (it comes with a token). Default none: no team can be stated for such a principal. |
| `jwt.attr_claims` | Object mapping JWT claim names to `$user.<attr>` attribute names used in `rows ... where` rules (here `{"branch": "branch"}`). |
| `audit_log` | Path to the JSON-lines audit log file (`audit.jsonl`). |
| `mcp_data` | Defaults to `true`: exposes aggregate tools (`aggregate_read`, `aggregate_search`, `proposal_*`, etc.) on `POST /mcp`. Set `"mcp_data": false` globally or per `api_keys[]` entry to restrict MCP sessions to memory and state only. |
| `proposals` | Defaults to `true`: enables `/v1/proposals` and the `proposal_*` MCP tools. Set `"proposals": false` to turn them off (returns 404). |

In production your identity provider holds the signing key and publishes the key set; this step
generates a throwaway key so the whole flow runs on one machine. The helper functions it writes
to `access.env` (`mint_jwt`, `mcp`) are used by every later step.

<!-- test: guide-agent-access/01-setup.sh -->
```sh
# 1. Check the schema and its profiles before starting the server.
oliviadb schema check desk.olv
oliviadb profile check desk.olv

# 2. Local TLS certificate (CA:FALSE is required by the server's rustls config).
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 365 \
  -subj /CN=localhost -addext subjectAltName=DNS:localhost,IP:127.0.0.1 \
  -addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=serverAuth \
  -keyout server.key -out server.pem 2>/dev/null

# 3. Test IdP RSA-2048 signing key and JWKS file (for RFC 8693 exchanged JWTs).
openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048 -out idp.key 2>/dev/null
openssl pkey -in idp.key -pubout -outform DER -out idp.pub.der 2>/dev/null
python3 - <<'PY'
import base64, json

data = open("idp.pub.der", "rb").read()
def read_tlv(buf, pos):
    tag = buf[pos]; pos += 1
    length = buf[pos]; pos += 1
    if length & 0x80:
        n = length & 0x7f
        length = int.from_bytes(buf[pos:pos + n], "big"); pos += n
    return tag, buf[pos:pos + length], pos + length

_, spki, _ = read_tlv(data, 0)
_, _, pos = read_tlv(spki, 0)           # AlgorithmIdentifier
_, bitstr, _ = read_tlv(spki, pos)      # BIT STRING (leading 0x00 unused-bits byte)
_, rsakey, _ = read_tlv(bitstr[1:], 0)  # RSAPublicKey SEQUENCE
_, n_bytes, pos = read_tlv(rsakey, 0)
_, e_bytes, _ = read_tlv(rsakey, pos)
b64u = lambda b: base64.urlsafe_b64encode(b.lstrip(b"\x00")).rstrip(b"=").decode()
jwks = {"keys": [{"kty": "RSA", "kid": "idp-k1", "alg": "RS256", "use": "sig",
                  "n": b64u(n_bytes), "e": b64u(e_bytes)}]}
open("jwks.json", "w").write(json.dumps(jwks))
PY

# 4. Two static API keys for backend services: app (writer) and review-ui (approver).
(umask 077; openssl rand -hex 24 > app.key; openssl rand -hex 24 > reviewer.key)
hash() { oliviadb-server --hash-key - < "$1.key"; }

cat > config.json <<JSON
{
  "listen": "127.0.0.1:8443",
  "public_url": "https://localhost:8443",
  "dir": "data",
  "tls": {"cert": "server.pem", "key": "server.key"},
  "schema": "desk.olv",
  "audit_log": "audit.jsonl",
  "jwt": {
    "issuer": "https://idp.example",
    "audience": "https://localhost:8443",
    "jwks_file": "jwks.json",
    "tenant_claim": "oliviadb_tenant",
    "teams_claim": "groups",
    "attr_claims": {"branch": "branch"}
  },
  "api_keys": [
    {"id": "app-svc", "sha256": "$(hash app)", "tenant": "acme", "principal": "app",
     "scopes": ["read", "write"]},
    {"id": "review-svc", "sha256": "$(hash reviewer)", "tenant": "acme", "principal": "review-ui",
     "scopes": ["read", "write"]}
  ]
}
JSON

oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 150); do curl -fsS --cacert server.pem https://localhost:8443/readyz >/dev/null 2>&1 && break; sleep 0.2; done
curl -fsS --cacert server.pem https://localhost:8443/readyz >/dev/null

# 5. Helpers for later steps.
cat > access.env <<ENV
export OLIVIADB_URL=https://localhost:8443
export CURL_CA_BUNDLE=$PWD/server.pem
export APP_KEY=\$(cat $PWD/app.key)
export REVIEWER_KEY=\$(cat $PWD/reviewer.key)
ENV
cat >> access.env <<'ENV'
# mint_jwt SUB AGENT BRANCH SCOPES: builds an RS256 RFC 8693 exchanged token.
mint_jwt() {
  python3 - "$1" "$2" "$3" "$4" <<'PY'
import base64, json, subprocess, sys, time
sub, agent, branch, scope = sys.argv[1:5]
b64u = lambda b: base64.urlsafe_b64encode(b).rstrip(b"=").decode()
now = int(time.time())
hdr = {"alg": "RS256", "typ": "JWT", "kid": "idp-k1"}
claims = {
    "iss": "https://idp.example",
    "aud": "https://localhost:8443",
    "sub": sub,
    "act": {"sub": agent},
    "oliviadb_tenant": "acme",
    "scope": scope,
    "branch": branch,
    "iat": now,
    "exp": now + 3600,
}
signing_input = f"{b64u(json.dumps(hdr).encode())}.{b64u(json.dumps(claims).encode())}"
sig = subprocess.check_output(["openssl", "dgst", "-sha256", "-sign", "idp.key", "-binary"],
                              input=signing_input.encode())
print(f"{signing_input}.{b64u(sig)}")
PY
}

# mcp TOKEN METHOD [TOOL] PARAMS_JSON: one Streamable HTTP MCP call (2026-07-28).
mcp() {
  tok="$1"; method="$2"
  if [ "$#" -eq 4 ]; then
    tool="$3"; params="$4"
    curl -fsS -H "Authorization: Bearer $tok" -H 'Content-Type: application/json' \
      -H 'MCP-Protocol-Version: 2026-07-28' -H "Mcp-Method: $method" -H "Mcp-Name: $tool" \
      "$OLIVIADB_URL/mcp" \
      -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"$method\",\"params\":{\"_meta\":{\"io.modelcontextprotocol/protocolVersion\":\"2026-07-28\"},\"name\":\"$tool\",\"arguments\":$params}}"
  else
    params="$3"
    curl -fsS -H "Authorization: Bearer $tok" -H 'Content-Type: application/json' \
      -H 'MCP-Protocol-Version: 2026-07-28' -H "Mcp-Method: $method" \
      "$OLIVIADB_URL/mcp" \
      -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"$method\",\"params\":{\"_meta\":{\"io.modelcontextprotocol/protocolVersion\":\"2026-07-28\"},$params}}"
  fi
}
ENV

# 6. Seed two customers in different branches as the app service.
. ./access.env
curl -fsS -X POST "$OLIVIADB_URL/v1/aggregates/Customer/C1" \
  -H "Authorization: Token $APP_KEY" -H 'Content-Type: application/json' \
  -d '{"fields":{"name":"Ada North","tax_id":"999-88-7766","branch":"NORTH","region":"EU"}}' >/dev/null
curl -fsS -X POST "$OLIVIADB_URL/v1/aggregates/Customer/C1/Note/1" \
  -H "Authorization: Token $APP_KEY" -H 'Content-Type: application/json' \
  -d '{"fields":{"summary":"Billing call","memo":"VIP escalation code 4411"}}' >/dev/null
curl -fsS -X POST "$OLIVIADB_URL/v1/aggregates/Customer/C2" \
  -H "Authorization: Token $APP_KEY" -H 'Content-Type: application/json' \
  -d '{"fields":{"name":"Ben South","tax_id":"111-22-3344","branch":"SOUTH","region":"EU"}}' >/dev/null
```

To check the result by hand, `curl --cacert server.pem https://localhost:8443/readyz` must
answer `200`.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, set up oliviadb-server for OAuth in config.json: jwt.issuer,
    jwt.audience, jwt.jwks_url pointing at our identity provider (jwks_file for local tests),
    tenant_claim, attr_claims {"branch":"branch"} and audit_log. Run oliviadb schema check and
    profile check on the schema first, start the server over TLS, and verify GET /readyz
    returns 200.
    ```

## 3. Connect the agent over MCP with an exchanged OAuth token

What this step does: authenticates the agent to `POST /mcp` using an RFC 8693 exchanged JWT
where `sub` is `"user-claire"` (the human user in branch `NORTH`) and `act.sub` is
`"support-agent"` (the AI agent).

How OliviaDB reads an exchanged JWT (`open/crates/oliviadb-server/src/auth.rs`):

* **Signature algorithms accepted**: `RS256`, `PS256`, `ES256` (P-256), and `EdDSA` / `Ed25519`.
  Tokens with `alg: none` or a `crit` header are always rejected.
* **Principal vs acting user**: when `act.sub` is present, `act.sub` becomes the `principal`
  (selecting `profile support_agent for agent "support-agent"`), and `sub` is recorded as the
  acting `user`. Without `act`, the principal falls back to `client_id`, `azp`, or `sub`.
* **Scopes to profiles**: `oliviadb.read` -> `read`, `oliviadb.write` -> `write` (required for
  memory writes and proposal submission), `oliviadb.admin` -> `admin`, `oliviadb.memory_audit` ->
  `memory_audit`. Both space-delimited `scope` strings and `scp` arrays are accepted.
* **Claims in the token this step uses** (the `mint_jwt` helper of step 2 builds exactly this):

  | Claim | Value here | Meaning to OliviaDB |
  |---|---|---|
  | `iss` | `https://idp.example` | Must equal `jwt.issuer`. |
  | `aud` | `https://localhost:8443` | Must name this server (`jwt.audience`). |
  | `sub` | `user-claire` | The acting user, written to the audit log. |
  | `act.sub` | `support-agent` | The agent; selects `profile support_agent`. |
  | `oliviadb_tenant` | `acme` | The tenant (`jwt.tenant_claim`). |
  | `scope` | `oliviadb.read oliviadb.write` | Profiles the token may use. |
  | `branch` | `NORTH` | User attribute; becomes `$user.branch` through `jwt.attr_claims`. |
  | `exp` | one hour ahead | Expiry; a minute of clock leeway is allowed. |

* **OAuth discovery**: because `jwt` is configured, an unauthenticated request to `/mcp` answers
  `401` with `WWW-Authenticate` pointing at RFC 9728 protected resource metadata
  (`/.well-known/oauth-protected-resource/mcp`).

<!-- test: guide-agent-access/02-oauth-mcp.sh -->
```sh
. ./access.env
JWT=$(mint_jwt user-claire support-agent NORTH "oliviadb.read oliviadb.write")

# 1. Protected resource metadata (RFC 9728) is advertised automatically when jwt is configured.
curl -fsS "$OLIVIADB_URL/.well-known/oauth-protected-resource/mcp" \
  | python3 -c 'import json,sys; m=json.load(sys.stdin); assert m["authorization_servers"] == ["https://idp.example"]'

# 2. List MCP tools offered to support-agent: read + proposal submission, never approval.
mcp "$JWT" tools/list '"cursor":null' | python3 -c '
import json, sys
names = {t["name"] for t in json.load(sys.stdin)["result"]["tools"]}
for want in ("aggregate_read", "aggregate_search", "proposal_submit", "proposal_list", "proposal_get", "proposal_withdraw"):
    assert want in names, f"missing {want}"
for forbid in ("proposal_approve", "proposal_reject"):
    assert forbid not in names, f"agent must not see {forbid}"
print("MCP tools ok:", sorted(n for n in names if n.startswith(("aggregate_", "proposal_"))))
'

# 3. Read Customer/C1 (branch NORTH) over MCP: tax_id is masked, Note.memo is stripped.
mcp "$JWT" tools/call aggregate_read '{"path":"Customer/C1","tree":true}' | python3 -c '
import json, sys
r = json.load(sys.stdin)["result"]["structuredContent"]
assert r["fields"]["tax_id"] == "***7766", r
assert r["fields"]["name"] == "Ada North"
note = r["children"]["Note"][0]["fields"]
assert note == {"summary": "Billing call"}, f"memo leaked: {note}"
print("C1 read ok: tax_id =", r["fields"]["tax_id"])
'

# 4. Read Customer/C2 (branch SOUTH): refused as 404 not-found.
mcp "$JWT" tools/call aggregate_read '{"path":"Customer/C2"}' | python3 -c '
import json, sys
r = json.load(sys.stdin)["result"]
assert r.get("isError") is True and r["structuredContent"]["status"] == 404, r
print("C2 hidden by row rule: status 404")
'
```

### When to use the stdio MCP server (`oliviadb-mcp`) instead

`oliviadb-mcp` is a separate binary for a **single local agent** (such as a coding agent or
desktop assistant on one workstation) that launches MCP servers as child processes over standard
input and output.

```json
{
  "mcpServers": {
    "oliviadb": {
      "command": "oliviadb-mcp",
      "args": [
        "--dir", "/path/to/agent-memory",
        "--tenant", "acme",
        "--principal", "local-dev",
        "--teams", "support",
        "--scopes", "read,write"
      ]
    }
  }
}
```

Exact flags (verified in `open/crates/oliviadb-mcp/src/bin/oliviadb-mcp.rs`): `--dir`,
`--tenant`, `--principal`, optional `--teams` (comma-separated), `--profiles` (default `read`;
comma-separated from `read`, `write`, `admin`, `memory_audit`), and `--models` / `--no-rerank`
(requires a build with the `models` feature).

Know the boundary between the two servers:

| Capability | `POST /mcp` on `oliviadb-server` | `oliviadb-mcp` (stdio) |
|---|---|---|
| Agent memory & agent state | yes | yes (exclusive lock on `--dir`) |
| Native aggregates (`aggregate_*`) & proposals (`proposal_*`) | yes (under access profiles) | no (`oliviadb-mcp` opens a memory directory only) |
| OAuth / JWT token exchange & multi-principal access | yes | no (fixed single tenant and principal) |
| Audit log (`audit.jsonl`) & two-admin erasure confirmation | yes | no |

For any multi-user agent or any agent reading business aggregates, use `POST /mcp` on
`oliviadb-server`. Clients that speak earlier MCP revisions (`2025-06-18` or `2025-11-25`) work
on the same endpoint without extra configuration ([MCP server: earlier revisions](mcp.md#clients-of-earlier-revisions)).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, connect our agent runtime to OliviaDB over MCP at
    https://<host>/mcp with an exchanged JWT (sub = the user, act.sub = "support-agent"). Run
    tools/list and assert it contains aggregate_read, aggregate_search and proposal_submit and
    does not contain proposal_approve; read a record in the user's branch and assert tax_id comes
    back masked, and a record in another branch answers 404.
    ```

## 4. Test that a masked field never leaks

What this step does: proves five properties against the live server as `support-agent` acting
for `user-claire`:

1. **Direct read**: the raw `tax_id` prefix (`999-88`) and excluded `memo` (`4411`) never appear.
2. **Filter oracle (`where`)**: filtering a listing on a masked field (`tax_id`) or excluded
   field is refused with HTTP `403`, so an agent cannot guess a masked value by testing equality
   or counting matches.
3. **Full-text search (`aggregate_search`)**: searching for the hidden prefix of the masked
   `tax_id` (`999-88`) or the excluded `memo` (`4411`) returns zero hits because search scores
   only the visible, masked projection (`***7766` exposes only the last four digits).
4. **Existence oracle (`rows`)**: reading a customer in another branch (`Customer/C2`) returns
   the exact same `404` status as a nonexistent key (`Customer/NOPE`).
5. **Direct write refusal**: with only `propose` grants the agent is not offered `aggregate_txn`, and calling it is refused.

<!-- test: guide-agent-access/03-leak-tests.sh -->
```sh
. ./access.env
JWT=$(mint_jwt user-claire support-agent NORTH "oliviadb.read oliviadb.write")

# 1. Raw masked tax_id and excluded memo never appear in a tree read.
body=$(curl -fsS -H "Authorization: Bearer $JWT" "$OLIVIADB_URL/v1/aggregates/Customer/C1?tree=true")
echo "$body" | grep -q '\*\*\*7766'
! echo "$body" | grep -q '999-88'
! echo "$body" | grep -q '4411'

# 2. Filtering a listing on a masked field is refused with 403 (no filter oracle).
code=$(curl -sS -o /dev/null -w '%{http_code}' -G \
  -H "Authorization: Bearer $JWT" \
  "$OLIVIADB_URL/v1/aggregates/Customer" \
  --data-urlencode 'where={"tax_id":{"eq":"999-88-7766"}}')
test "$code" = "403"

# 3. Full-text search for the hidden prefix of tax_id or the excluded memo returns zero hits.
for secret in "999-88" "4411"; do
  mcp "$JWT" tools/call aggregate_search "{\"aggregate\":\"Customer\",\"query\":\"$secret\",\"budget\":500}" \
    | python3 -c 'import json,sys; r=json.load(sys.stdin)["result"]["structuredContent"]; assert r["results"] == [], r'
done

# 4. Cross-branch customer and nonexistent customer both answer 404.
c2=$(curl -sS -o /dev/null -w '%{http_code}' -H "Authorization: Bearer $JWT" "$OLIVIADB_URL/v1/aggregates/Customer/C2")
nope=$(curl -sS -o /dev/null -w '%{http_code}' -H "Authorization: Bearer $JWT" "$OLIVIADB_URL/v1/aggregates/Customer/NOPE")
test "$c2" = "404" -a "$nope" = "404"

# 5. Direct write via aggregate_txn: a profile with only propose grants is not offered the tool
# (propose is not write), and a call to it is refused.
mcp "$JWT" tools/list '"cursor":null' \
  | python3 -c 'import json,sys; names = [t["name"] for t in json.load(sys.stdin)["result"]["tools"]]; assert "aggregate_txn" not in names, names'
if mcp "$JWT" tools/call aggregate_txn '{"ops":[{"op":"update","path":"Customer/C1","fields":{"region":"UK"}}]}' >/dev/null 2>&1; then
  echo "aggregate_txn was accepted" >&2; exit 1
fi
```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, write an automated integration test for our agent profile
    that asserts: (1) masked fields return their masked form, (2) a listing where-filter on any
    masked field returns 403, (3) aggregate_search for raw masked or excluded values returns zero
    hits, (4) rows outside $user.branch answer 404, and (5) direct writes return 403.
    ```

## 5. Run the propose-then-approve write path

What this step does: submits a change through MCP `proposal_submit` as `support-agent`, verifies
nothing changed yet and that the agent cannot approve its own proposal, inspects the diff and
approves it as `review-ui`, and finally verifies optimistic concurrency (`409 proposal-stale`)
when a record changes before approval.

<!-- test: guide-agent-access/04-proposals.sh -->
```sh
. ./access.env
JWT=$(mint_jwt user-claire support-agent NORTH "oliviadb.read oliviadb.write")

# 1. Agent proposes changing Customer/C1 region from EU to UK.
PID=$(mcp "$JWT" tools/call proposal_submit '{
  "reason": "customer relocated to London",
  "ops": [{"op": "update", "path": "Customer/C1", "fields": {"region": "UK"}}]
}' | python3 -c 'import json,sys; r=json.load(sys.stdin)["result"]["structuredContent"]; assert r["status"]=="pending"; print(r["id"])')

# 2. Nothing is written yet.
curl -fsS -H "Authorization: Token $APP_KEY" "$OLIVIADB_URL/v1/aggregates/Customer/C1" \
  | python3 -c 'import json,sys; assert json.load(sys.stdin)["fields"]["region"] == "EU"'

# 3. The agent cannot approve its own proposal (403).
code=$(curl -sS -o /dev/null -w '%{http_code}' -X POST \
  -H "Authorization: Bearer $JWT" -H 'Content-Type: application/json' \
  "$OLIVIADB_URL/v1/proposals/$PID/approve" -d '{"reason":"self-approve"}')
test "$code" = "403"

# 4. Reviewer lists the queue, inspects the diff, and approves.
curl -fsS -H "Authorization: Token $REVIEWER_KEY" "$OLIVIADB_URL/v1/proposals" \
  | python3 -c 'import json,sys; ids=[p["id"] for p in json.load(sys.stdin)["proposals"]]; assert sys.argv[1] in ids' "$PID"

curl -fsS -H "Authorization: Token $REVIEWER_KEY" "$OLIVIADB_URL/v1/proposals/$PID" \
  | python3 -c '
import json, sys
p = json.load(sys.stdin)
assert p["applies"]["ok"] is True, p
assert p["ops"][0]["changes"]["region"] == {"from": "EU", "to": "UK"}, p
'

curl -fsS -X POST -H "Authorization: Token $REVIEWER_KEY" -H 'Content-Type: application/json' \
  "$OLIVIADB_URL/v1/proposals/$PID/approve" -d '{"reason":"confirmed on ticket 8812"}' \
  | python3 -c 'import json,sys; assert json.load(sys.stdin)["status"] == "approved"'

# 5. Customer/C1 now holds region UK.
curl -fsS -H "Authorization: Token $APP_KEY" "$OLIVIADB_URL/v1/aggregates/Customer/C1" \
  | python3 -c 'import json,sys; assert json.load(sys.stdin)["fields"]["region"] == "UK"'

# 6. Stale check: submit a second proposal, mutate the record directly, then try to approve.
PID2=$(mcp "$JWT" tools/call proposal_submit '{
  "reason": "move to Berlin",
  "ops": [{"op": "update", "path": "Customer/C1", "fields": {"region": "DE"}}]
}' | python3 -c 'import json,sys; print(json.load(sys.stdin)["result"]["structuredContent"]["id"])')

curl -fsS -X PATCH -H "Authorization: Token $APP_KEY" -H 'Content-Type: application/json' \
  "$OLIVIADB_URL/v1/aggregates/Customer/C1" -d '{"fields":{"region":"FR"}}' >/dev/null

stale_code=$(curl -sS -o stale.json -w '%{http_code}' -X POST \
  -H "Authorization: Token $REVIEWER_KEY" -H 'Content-Type: application/json' \
  "$OLIVIADB_URL/v1/proposals/$PID2/approve" -d '{"reason":"late approval"}')
test "$stale_code" = "409"
grep -q 'proposal-stale' stale.json
curl -fsS -H "Authorization: Token $APP_KEY" "$OLIVIADB_URL/v1/aggregates/Customer/C1" \
  | python3 -c 'import json,sys; assert json.load(sys.stdin)["fields"]["region"] == "FR"'
```

Why the order matters: the proposal remembers the state of the record it was written against.
Approval applies the change only if that state is still current, so a reviewer can never
overwrite a newer edit by accident (`409 proposal-stale`). A proposal also carries a reason; the
audit log keeps it.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, change our agent integration so it never writes directly:
    it calls proposal_submit with a reason and ops, stores the returned id, and polls
    proposal_get. Add a test that the agent is not offered aggregate_txn and on approving its own
    proposal, that a reviewer-service key approves it, and that approving after the record
    changed answers 409 proposal-stale.
    ```

## 6. Verify the audit trail (`audit.jsonl`)

What this step does: checks `audit.jsonl` to confirm every MCP call and proposal event recorded
who acted (`principal`, `user`, `auth`, `tool`, `event`) and that zero sensitive field values
ever entered the log.

<!-- test: guide-agent-access/05-audit.sh -->
```sh
python3 - <<'PY'
import json

lines = [json.loads(line) for line in open("audit.jsonl") if line.strip()]
mcp_reads = [
    l for l in lines
    if l.get("protocol") == "mcp"
    and l.get("principal") == "support-agent"
    and l.get("user") == "user-claire"
    and l.get("auth") == "jwt"
    and any(m.get("tool") == "aggregate_read" for m in l.get("mcp", []))
]
assert mcp_reads, "expected audited MCP aggregate_read for support-agent acting as user-claire"

events = {l.get("event") for l in lines if "event" in l}
for ev in ("proposal.submit", "proposal.approve", "proposal.stale"):
    assert ev in events, f"missing audit event {ev}: {events}"

print(f"audit ok: {len(lines)} lines, proposal events = {sorted(events)}")
PY

# Field values are never written to the audit log (a matching line is printed).
if grep -nE '999-88-7766|code 4411' audit.jsonl; then exit 1; fi
```

Keep personal data out of proposal `reason` strings: the audit log records `reason`, whereas
record field values are never logged.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, verify audit logging: send an MCP aggregate_read and a
    proposal_submit as support-agent acting for user-claire, then parse audit.jsonl and assert a
    line with protocol "mcp", principal "support-agent", user "user-claire", auth "jwt" and the
    events proposal.submit, proposal.approve, and proposal.stale exist, and that no record field
    value appears anywhere in the file.
    ```

## Switching controls on and off

| Control | Switch | Effect when off |
|---|---|---|
| Aggregate tools over MCP (server-wide) | `"mcp_data": false` in `config.json` | `POST /mcp` serves memory and agent state only; REST and native routes continue |
| Aggregate tools over MCP (one principal) | `"mcp_data": false` on its `api_keys[]` entry | That principal's `tools/list` omits `aggregate_*` and `proposal_*` |
| Proposals (server-wide) | `"proposals": false` in `config.json` | `/v1/proposals` returns 404 and MCP hides all six `proposal_*` tools |
| Cross-aggregate proposals | `"cross_txn": false` in `config.json` | Server refuses profiles declaring `txn scope cross` at startup |
| OAuth / JWT authentication | Omit `"jwt"` from `config.json` | Only static `api_keys` are accepted; `/.well-known/oauth-protected-resource` returns 404 |
| Audit log | Omit `"audit_log"` from `config.json` | No JSONL file is written (note: operator `memory_audit` view routes require `audit_log` and return 503 without it) |

## Next steps

* [Proposals reference](proposals.md): multi-record proposals (`txn scope cross`), expiry,
  withdrawal, and subject erasure of pending proposals.
* [MCP server reference](mcp.md): full tool catalogue, earlier protocol revisions, watches, and
  headers.
* [Agent data access (Enterprise)](agent-data.md): agent PSBs over replicated IMS DL/I
  databases.
* [Long-term memory for agents](guide-agent-memory.md): give the same agent bitemporal memory,
  token-budgeted recall, and GDPR erasure.
