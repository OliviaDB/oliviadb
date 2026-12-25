// SPDX-License-Identifier: Apache-2.0
//! Conformance with the MCP specification, revision 2026-07-28: every message the server
//! sends in a scripted session is validated against the specification's JSON Schema, and
//! the specification's own example requests are replayed. The schema is the external
//! oracle (`tools/fetch-mcp-spec.sh`; `OLIVIADB_MCP_SPEC`). Skipped with a message when absent.

use oliviadb_mcp::{Profile, Server};
use oliviadb_memory::{Config, Memory};
use serde_json::{Value, json};
use std::sync::Arc;

fn spec_dir() -> Option<std::path::PathBuf> {
    let d = std::env::var_os("OLIVIADB_MCP_SPEC").map(std::path::PathBuf::from).unwrap_or_else(|| {
        std::path::PathBuf::from(std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).unwrap_or_default()).join(".cache/oliviadb-eval/mcp/spec")
    });
    let s = d.join("schema/2026-07-28");
    s.join("schema.json").exists().then_some(s)
}

struct Checker {
    defs: Value,
    checked: usize,
}

impl Checker {
    fn check(&mut self, def: &str, msg: &Value) {
        let schema = json!({"$schema": "https://json-schema.org/draft/2020-12/schema", "$ref": format!("#/$defs/{def}"), "$defs": self.defs});
        let v = jsonschema::validator_for(&schema).unwrap();
        let errs: Vec<String> = v.iter_errors(msg).map(|e| format!("{} at {}", e, e.instance_path())).collect();
        assert!(errs.is_empty(), "{def} violated by {msg:#}:\n{}", errs.join("\n"));
        self.checked += 1;
    }
}

fn meta() -> Value {
    json!({"io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientInfo": {"name": "conformance", "version": "1"}, "io.modelcontextprotocol/clientCapabilities": {}})
}

fn req(id: i64, method: &str, mut params: Value) -> Value {
    params["_meta"] = meta();
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

/// The schema definition of a response to `method`.
fn result_def(method: &str, msg: &Value) -> &'static str {
    if msg.get("error").is_some() {
        return "JSONRPCErrorResponse";
    }
    if msg["result"]["resultType"] == "input_required" {
        return "InputRequiredResult";
    }
    match method {
        "server/discover" => "DiscoverResultResponse",
        "tools/list" => "ListToolsResultResponse",
        "tools/call" => "CallToolResultResponse",
        "resources/list" => "ListResourcesResultResponse",
        "resources/templates/list" => "ListResourceTemplatesResultResponse",
        "resources/read" => "ReadResourceResultResponse",
        "prompts/list" => "ListPromptsResultResponse",
        "prompts/get" => "GetPromptResultResponse",
        "completion/complete" => "CompleteResultResponse",
        "subscriptions/listen" => "SubscriptionsListenResultResponse",
        m => panic!("no definition for {m}"),
    }
}

fn notification_def(method: &str) -> &'static str {
    match method {
        "notifications/subscriptions/acknowledged" => "SubscriptionsAcknowledgedNotification",
        "notifications/resources/updated" => "ResourceUpdatedNotification",
        m => panic!("unexpected notification {m}"),
    }
}

/// Send `msg`, validate everything the server answers; returns the response (if any).
fn send(srv: &Server, ck: &mut Checker, msg: &Value) -> Option<Value> {
    let method = msg["method"].as_str().unwrap_or("").to_string();
    let mut resp = None;
    for out in srv.handle(msg).into_iter().chain(srv.poll()) {
        if out.get("method").is_some() {
            ck.check(notification_def(out["method"].as_str().unwrap()), &out);
        } else {
            let m = if method == "notifications/cancelled" { "subscriptions/listen" } else { &method };
            let def = result_def(m, &out);
            if def == "InputRequiredResult" {
                ck.check("JSONRPCResultResponse", &out);
                ck.check(def, &out["result"]);
            } else {
                ck.check(def, &out);
            }
            resp = Some(out);
        }
    }
    resp
}

fn server(name: &str) -> (Server, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-mcp-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-3"))).unwrap());
    (Server::new(mem, "acme", "agent-a", vec![], vec![Profile::Read, Profile::Memory, Profile::Admin]), d)
}

#[test]
fn scripted_session_conforms() {
    let Some(spec) = spec_dir() else {
        eprintln!("MCP spec not found: run tools/fetch-mcp-spec.sh (skipped)");
        return;
    };
    let schema: Value = serde_json::from_str(&std::fs::read_to_string(spec.join("schema.json")).unwrap()).unwrap();
    let mut ck = Checker { defs: schema["$defs"].clone(), checked: 0 };
    let (srv, dir) = server("script");
    srv.set_confirm_base("https://example.test/v1/admin/confirmations/");
    let r = send(&srv, &mut ck, &req(1, "server/discover", json!({}))).unwrap();
    assert_eq!(r["result"]["supportedVersions"][0], "2026-07-28");
    let tools = send(&srv, &mut ck, &req(2, "tools/list", json!({}))).unwrap();
    assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), 35);
    let call = |id: i64, name: &str, args: Value| req(id, "tools/call", json!({"name": name, "arguments": args}));
    // Agent state: write, read, search, list (each message checked against the schema).
    let r = send(&srv, &mut ck, &call(90, "state_put", json!({"namespace": ["chat", "t1"], "key": "k1", "value": {"role": "user", "text": "hello Oslo"}})))
        .unwrap();
    assert_eq!(r["result"]["structuredContent"]["version"], 1);
    let r = send(&srv, &mut ck, &call(91, "state_get", json!({"namespace": ["chat", "t1"], "key": "k1"}))).unwrap();
    assert_eq!(r["result"]["structuredContent"]["value"]["text"], "hello Oslo");
    let r = send(&srv, &mut ck, &call(92, "state_search", json!({"namespace_prefix": ["chat"], "query": "Oslo"}))).unwrap();
    assert_eq!(r["result"]["structuredContent"]["items"][0]["key"], "k1");
    let r = send(&srv, &mut ck, &call(93, "state_put", json!({"namespace": ["chat", "t1"], "key": "k1", "value": {}, "expected_version": 7}))).unwrap();
    assert_eq!(r["result"]["isError"], true);
    // Issue 257: the document counter is the `revision` (answers carry both names), and
    // `expected_revision` is the name of `expected_version`; giving both is refused.
    let g = send(&srv, &mut ck, &call(931, "state_get", json!({"namespace": ["chat", "t1"], "key": "k1"}))).unwrap();
    assert_eq!(g["result"]["structuredContent"]["revision"], g["result"]["structuredContent"]["version"]);
    let r = send(&srv, &mut ck, &call(932, "state_put", json!({"namespace": ["chat", "t1"], "key": "k1", "value": {}, "expected_revision": 7}))).unwrap();
    assert_eq!(r["result"]["isError"], true);
    let r = send(
        &srv,
        &mut ck,
        &call(933, "state_put", json!({"namespace": ["chat", "t1"], "key": "k1", "value": {"text": "hello Oslo"}, "expected_revision": 1})),
    )
    .unwrap();
    assert_eq!((r["result"]["structuredContent"]["revision"].clone(), r["result"]["structuredContent"]["version"].clone()), (json!(2), json!(2)), "{r}");
    let r = send(
        &srv,
        &mut ck,
        &call(934, "state_put", json!({"namespace": ["chat", "t1"], "key": "k1", "value": {}, "expected_revision": 2, "expected_version": 2})),
    )
    .unwrap();
    assert_eq!(r["result"]["isError"], true);
    // An atomic update (an optimistic transaction): a counter created, then increased.
    for (id, n) in [(94, 2), (95, 4)] {
        let r = send(
            &srv,
            &mut ck,
            &call(
                id,
                "state_update",
                json!({"namespace": ["chat", "t1"], "key": "count", "ops": [{"op": "inc", "path": "/n", "by": 3}, {"op": "inc", "path": "/n", "by": -1}]}),
            ),
        )
        .unwrap();
        assert_eq!(r["result"]["structuredContent"]["value"]["n"], n, "{r}");
    }
    let w = send(&srv, &mut ck, &call(3, "memory_watch", json!({"entities": ["Eve"]}))).unwrap();
    let wuri = w["result"]["structuredContent"]["uri"].as_str().unwrap().to_string();
    let ack = srv.handle(&req(4, "subscriptions/listen", json!({"notifications": {"resourceSubscriptions": [wuri.clone(), "file:///other"]}})));
    ck.check("SubscriptionsAcknowledgedNotification", &ack[0]);
    assert_eq!(ack[0]["params"]["notifications"]["resourceSubscriptions"], json!([wuri.clone()]));
    let rem = send(&srv, &mut ck, &call(5, "memory_remember", json!({"step_id": "s1", "thread": "t1", "text": "Eve lives in Lyon and works at Acme.", "entities": ["Eve"], "facts": [{"entity": "Eve", "attr": "location", "value": "Lyon"}, {"entity": "Eve", "attr": "employer", "value": "Acme"}]}))).unwrap();
    assert!(rem["result"]["structuredContent"]["decisions"].as_array().unwrap().len() == 2);
    let updates = srv.poll();
    assert!(updates.is_empty(), "poll inside send already delivered the update");
    let watch = send(&srv, &mut ck, &req(6, "resources/read", json!({"uri": wuri}))).unwrap();
    assert!(!serde_json::from_str::<Value>(watch["result"]["contents"][0]["text"].as_str().unwrap()).unwrap()["events"].as_array().unwrap().is_empty());
    let rc = send(&srv, &mut ck, &call(7, "memory_recall", json!({"query": "where does Eve live", "budget": 300}))).unwrap();
    let st = &rc["result"]["structuredContent"];
    let pack = st["pack"].as_str().unwrap().to_string();
    let r0 = st["items"][0]["ref"].as_str().unwrap().to_string();
    assert!(rc["result"]["content"][0]["text"].as_str().unwrap().contains("Lyon"));
    // Closed-loop retrieval: search finds the episode, the window reads it verbatim.
    let sr = send(&srv, &mut ck, &call(80, "memory_search", json!({"query": "Lyon", "kind": "episodes"}))).unwrap();
    let hit = &sr["result"]["structuredContent"]["hits"][0];
    assert_eq!(hit["thread"], "t1");
    assert!(sr["result"]["content"][0]["text"].as_str().unwrap().contains("Eve lives in Lyon"));
    let ep = hit["id"].clone();
    let rd = send(&srv, &mut ck, &call(81, "memory_read", json!({"thread": "t1", "around": ep}))).unwrap();
    assert_eq!(rd["result"]["structuredContent"]["episodes"][0]["text"], "Eve lives in Lyon and works at Acme.");
    let bad = send(&srv, &mut ck, &call(82, "memory_search", json!({"query": "Lyon", "since": "yesterday"}))).unwrap();
    assert_eq!(bad["result"]["isError"], true);
    send(&srv, &mut ck, &call(8, "memory_expand", json!({"pack": pack, "ref": r0})));
    let fb = send(&srv, &mut ck, &call(9, "memory_feedback", json!({"pack": pack, "answer": format!("Lyon [{r0}]"), "outcome": "success"}))).unwrap();
    assert_eq!(fb["result"]["structuredContent"]["credited"], 1);
    // A forged or foreign handle is refused.
    let bad = send(&srv, &mut ck, &call(10, "memory_feedback", json!({"pack": "pk_AAAA", "outcome": "success"}))).unwrap();
    assert_eq!(bad["result"]["isError"], true);
    send(&srv, &mut ck, &call(11, "memory_browse", json!({"path": "ENTITY=Eve?history=true"})));
    send(&srv, &mut ck, &call(12, "memory_assert", json!({"entity": "Eve", "attr": "location", "value": "Paris", "evidence": "crm:1"})));
    send(&srv, &mut ck, &req(13, "resources/list", json!({})));
    send(&srv, &mut ck, &req(14, "resources/templates/list", json!({})));
    send(&srv, &mut ck, &req(15, "resources/read", json!({"uri": "oliviadb://acme/PRINCIPAL=agent-a/THREAD=t1"})));
    send(&srv, &mut ck, &req(16, "resources/read", json!({"uri": "oliviadb://other/ENTITY"})));
    send(&srv, &mut ck, &req(17, "prompts/list", json!({})));
    send(&srv, &mut ck, &req(18, "prompts/get", json!({"name": "dossier", "arguments": {"entity": "Eve"}})));
    send(
        &srv,
        &mut ck,
        &req(19, "completion/complete", json!({"ref": {"type": "ref/prompt", "name": "dossier"}, "argument": {"name": "entity", "value": "EN"}})),
    );
    send(&srv, &mut ck, &call(20, "memory_export_subject", json!({"entity": "Eve"})));
    // Erasure: input required (URL mode) → refused until approved out of band → done.
    let e1 = send(&srv, &mut ck, &call(21, "memory_erase_subject", json!({"entity": "Eve"}))).unwrap();
    let state = e1["result"]["requestState"].as_str().unwrap().to_string();
    let url = e1["result"]["inputRequests"]["confirm"]["params"]["url"].as_str().unwrap().to_string();
    let retry = |id: i64| {
        req(
            id,
            "tools/call",
            json!({"name": "memory_erase_subject", "arguments": {"entity": "Eve"}, "requestState": state, "inputResponses": {"confirm": {"action": "accept"}}}),
        )
    };
    let e2 = send(&srv, &mut ck, &retry(22)).unwrap();
    assert_eq!(e2["result"]["isError"], true, "the client's accept alone must not erase");
    srv.approve(url.rsplit('/').next().unwrap());
    // Confirmed by the other operator, but not accepted by the requester's user
    // (OliviaDB/oliviadb#993): nothing is erased, and the confirmation stays good.
    for (id, answers, why) in [
        (230, json!({"confirm": {"action": "decline"}}), "declined"),
        (231, json!({"confirm": {"action": "cancel"}}), "cancelled"),
        (232, json!(null), "no answer"),
        // An answer that is there and is no action is named as that, not as a missing one.
        (233, json!({"confirm": {"action": "yes"}}), "the answer has no action"),
        (234, json!({"confirm": "accept"}), "the answer has no action"),
        (235, json!({"other": {"action": "accept"}}), "no answer"),
    ] {
        let mut params = json!({"name": "memory_erase_subject", "arguments": {"entity": "Eve"}, "requestState": state});
        if !answers.is_null() {
            params["inputResponses"] = answers;
        }
        let r = send(&srv, &mut ck, &req(id, "tools/call", params)).unwrap();
        assert_eq!(r["result"]["isError"], true, "{r}");
        assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains(why), "{r}");
    }
    let e3 = send(&srv, &mut ck, &retry(23)).unwrap();
    assert_eq!(e3["result"]["structuredContent"]["key_destroyed"], true);
    let e4 = send(&srv, &mut ck, &retry(24)).unwrap();
    assert_eq!(e4["result"]["isError"], true, "a confirmation is single use");
    send(&srv, &mut ck, &call(25, "memory_consolidate", json!({})));
    // Protocol errors.
    let mut v = req(26, "tools/list", json!({}));
    v["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"] = json!("1900-01-01");
    let e = send(&srv, &mut ck, &v).unwrap();
    assert_eq!(e["error"]["code"], -32022);
    let e = send(&srv, &mut ck, &json!({"jsonrpc": "2.0", "id": 27, "method": "tools/list", "params": {}})).unwrap();
    assert_eq!(e["error"]["code"], -32602);
    assert_eq!(send(&srv, &mut ck, &req(28, "no/such", json!({}))).unwrap()["error"]["code"], -32601);
    assert_eq!(send(&srv, &mut ck, &call(29, "get_weather", json!({}))).unwrap()["error"]["code"], -32602);
    // Cancelling the listen request ends the stream with its result.
    let end = send(&srv, &mut ck, &json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 4}})).unwrap();
    assert_eq!(end["id"], 4);
    // A read-only profile lists and accepts only read tools.
    let ro = Server::new(
        Arc::new(Memory::open(Config::new(dir.join("ro"), oliviadb_testkit::key("master-4"))).unwrap()),
        "acme",
        "agent-b",
        vec![],
        vec![Profile::Read],
    );
    let t = send(&ro, &mut ck, &req(30, "tools/list", json!({}))).unwrap();
    assert!(t["result"]["tools"].as_array().unwrap().iter().all(|t| t["annotations"]["readOnlyHint"] == true));
    assert_eq!(send(&ro, &mut ck, &call(31, "memory_remember", json!({"step_id": "x", "thread": "t", "text": "x"}))).unwrap()["error"]["code"], -32602);
    eprintln!("{} messages validated against the 2026-07-28 schema", ck.checked);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn specification_examples_replay() {
    let Some(spec) = spec_dir() else {
        eprintln!("MCP spec not found: run tools/fetch-mcp-spec.sh (skipped)");
        return;
    };
    let schema: Value = serde_json::from_str(&std::fs::read_to_string(spec.join("schema.json")).unwrap()).unwrap();
    let mut ck = Checker { defs: schema["$defs"].clone(), checked: 0 };
    let (srv, dir) = server("examples");
    let mut n = 0;
    let mut dirs: Vec<_> = std::fs::read_dir(spec.join("examples")).unwrap().flatten().map(|e| e.path()).collect();
    dirs.sort();
    for d in dirs {
        let name = d.file_name().unwrap().to_string_lossy().to_string();
        if !name.ends_with("Request") || name == "JSONRPCRequest" {
            continue;
        }
        let mut files: Vec<_> = std::fs::read_dir(&d).unwrap().flatten().map(|e| e.path()).collect();
        files.sort();
        for f in files {
            let msg: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
            // Requests a server sends (sampling, elicitation, roots, input) are not ours to answer.
            let m = msg["method"].as_str().unwrap_or("");
            if ["sampling/createMessage", "elicitation/create", "roots/list"].contains(&m) || msg.get("id").is_none() {
                continue;
            }
            ck.check(&name, &msg);
            let mut r = send(&srv, &mut ck, &msg);
            if m == "subscriptions/listen" {
                // The stream stays open (acknowledged); cancelling it yields the result.
                assert!(r.is_none());
                r = send(&srv, &mut ck, &json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": msg["id"]}}));
            }
            let r = r.unwrap_or_else(|| panic!("no response to {}", f.display()));
            assert_eq!(r["id"], msg["id"]);
            n += 1;
        }
    }
    assert!(n >= 10, "only {n} example requests replayed");
    eprintln!("{n} specification example requests replayed, {} messages validated", ck.checked);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn schema_check_catches_violations() {
    let Some(spec) = spec_dir() else { return };
    let schema: Value = serde_json::from_str(&std::fs::read_to_string(spec.join("schema.json")).unwrap()).unwrap();
    let s = json!({"$schema": "https://json-schema.org/draft/2020-12/schema", "$ref": "#/$defs/DiscoverResultResponse", "$defs": schema["$defs"]});
    let v = jsonschema::validator_for(&s).unwrap();
    // Missing ttlMs and cacheScope: the oracle must refuse it.
    assert!(!v.is_valid(&json!({"jsonrpc": "2.0", "id": 1, "result": {"resultType": "complete", "supportedVersions": ["2026-07-28"], "capabilities": {}}})));
}

#[test]
fn policy_applies_to_recall_and_closes_navigation() {
    let d = std::env::temp_dir().join(format!("oliviadb-mcp-policy-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-2"))).unwrap());
    let admin = Server::new(mem.clone(), "acme", "agent-a", vec![], vec![Profile::Read, Profile::Memory]);
    let call = |id: i64, name: &str, args: Value| req(id, "tools/call", json!({"name": name, "arguments": args}));
    admin.handle(&call(1, "memory_remember", json!({"step_id": "a", "thread": "t", "text": "Ann works at Acme.", "entities": ["Ann"], "facts": [{"entity": "Ann", "attr": "employer", "value": "Acme"}], "visibility": "tenant"})));
    admin.handle(&call(2, "memory_remember", json!({"step_id": "b", "thread": "t", "text": "Ben works at Globex.", "entities": ["Ben"], "facts": [{"entity": "Ben", "attr": "employer", "value": "Globex"}], "visibility": "tenant"})));
    mem.set_entity_attrs("acme", "Ann", &[("branch", "A")]).unwrap();
    mem.set_entity_attrs("acme", "Ben", &[("branch", "B")]).unwrap();
    let pol = oliviadb_memory::Policy {
        name: "branch".into(),
        predicates: vec![oliviadb_memory::Predicate { attr: "branch".into(), op: oliviadb_memory::Op::Eq, values: vec!["$user.branch".into()] }],
        all_entities: false,
        attributes: None,
        masks: vec![],
        mask_personal_data: false,
    };
    let user = [("branch".to_string(), "A".to_string())].into();
    let srv = Server::new(mem, "acme", "agent-b", vec![], vec![Profile::Read]).with_policy(pol, user).unwrap();
    let r = srv.handle(&call(3, "memory_recall", json!({"query": "who works where Ann Ben Acme Globex", "budget": 400})));
    let text = r[0]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("Acme") && !text.contains("Ben") && !text.contains("Globex"), "{text}");
    // Navigation is filtered by the same policy: Ben is not listed and has no facts.
    let r = srv.handle(&call(4, "memory_browse", json!({"path": "ENTITY"})));
    let ents = r[0]["result"]["structuredContent"]["entities"].as_array().unwrap().clone();
    assert!(ents.contains(&json!("Ann")) && !ents.contains(&json!("Ben")), "{ents:?}");
    let r = srv.handle(&call(5, "memory_browse", json!({"path": "ENTITY=Ben"})));
    assert_eq!(r[0]["result"]["structuredContent"]["facts"], json!([]));
    let r = srv.handle(&call(6, "memory_browse", json!({"path": "ENTITY=Ann"})));
    assert_eq!(r[0]["result"]["structuredContent"]["facts"][0]["value"], "Acme");
    let r = srv.handle(&call(7, "memory_browse", json!({"path": "PRINCIPAL=agent-a/THREAD=t"})));
    let eps = r[0]["result"]["structuredContent"]["episodes"].as_array().unwrap().clone();
    assert!(eps.len() == 1 && eps[0]["text"].as_str().unwrap().contains("Ann"), "{eps:?}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn state_tools_mask_personal_data_before_filtering_and_ranking() {
    struct Masker;
    impl oliviadb_memory::text::TextMasker for Masker {
        fn spans(&self, text: &str) -> Vec<(usize, usize, String)> {
            text.match_indices("hiddenword").map(|(i, s)| (i, i + s.len(), "PERSON".into())).collect()
        }
    }
    for configured in [true, false] {
        let d = std::env::temp_dir().join(format!("oliviadb-mcp-state-masked-{configured}-{}", std::process::id()));
        let mut cfg = Config::new(&d, oliviadb_testkit::key("master-state-mask"));
        cfg.masker = configured.then_some(Arc::new(Masker) as _);
        let mem = Arc::new(Memory::open(cfg).unwrap());
        let session = |p| Server::new(mem.clone(), "acme", p, vec!["dev".into()], vec![Profile::Read, Profile::Memory]);
        let author = session("author");
        let text = "note hiddenword";
        let ns = json!(["notes"]);
        for (key, visibility) in [("a", "tenant"), ("b", "tenant"), ("private", "private")] {
            author.call_tool("state_put", &json!({"namespace": ns, "key": key, "visibility": visibility, "value": {"nested": [text]}})).unwrap();
        }
        let plain = session("reader");
        let mut policy = oliviadb_memory::Policy::allow_all();
        policy.mask_personal_data = true;
        let masked = session("reader").with_policy(policy, Default::default()).unwrap();
        let shown = if configured { "note [PERSON]" } else { "[masked]" };
        let call = |name: &str, a: Value| {
            let r = masked.handle(&req(1, "tools/call", json!({"name": name, "arguments": a}))).remove(0)["result"].take();
            assert_ne!(r["isError"], true, "{r}");
            assert!(!r.to_string().contains("hiddenword"), "both the MCP text and structured results must be masked: {r}");
            r["structuredContent"].clone()
        };
        let r = call("state_get", json!({"namespace": ns, "key": "a"}));
        assert_eq!(r["value"]["nested"][0], shown);
        let r = call("state_list", json!({"namespace": ns}));
        assert_eq!(r["items"].as_array().unwrap().len(), 2, "private items aren't shared with teammates");
        assert_eq!(r["items"][1]["value"]["nested"][0], shown);
        let r = call("state_search", json!({"namespace_prefix": ns, "filter": {"/nested/0": text}}));
        assert_eq!(r["items"], json!([]));
        let mut q = json!({"namespace_prefix": ns, "query": "person", "limit": 1});
        let curs = plain.call_tool("state_search", &q).unwrap()["next"].clone();
        let r = call("state_search", q.clone());
        assert_eq!(r["items"][0]["value"]["nested"][0], shown);
        q["after"] = r["next"].clone();
        let page2 = call("state_search", q.clone());
        assert_ne!(page2["items"][0]["key"], r["items"][0]["key"]);
        assert!(page2["next"].is_null());
        q["after"] = curs;
        assert!(masked.call_tool("state_search", &q).unwrap_err().unwrap().contains("invalid cursor"));
        drop((author, plain, masked, mem));
        std::fs::remove_dir_all(&d).unwrap();
    }
}

/// Sessions of different principals over one core: handles and watches stay with their
/// owner; the same principal in a new session (a network request) can use its own.
#[test]
fn sessions_share_a_core_but_not_handles() {
    let d = std::env::temp_dir().join(format!("oliviadb-mcp-core-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-5"))).unwrap());
    let core = oliviadb_mcp::Core::new(mem);
    let id = |p: &str| oliviadb_mcp::Identity { tenant: "acme".into(), principal: p.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] };
    let a = Server::session(core.clone(), id("agent-a"));
    a.call_tool("memory_remember", &json!({"step_id": "s1", "thread": "t", "text": "Ann works at Acme.", "entities": ["Ann"], "facts": [{"entity": "Ann", "attr": "employer", "value": "Acme"}]})).unwrap();
    // Transaction times exceed 2^53: results carry them as strings, arguments take either.
    let w = a.call_tool("memory_remember", &json!({"step_id": "s2", "thread": "t", "text": "Ann likes tea."})).unwrap();
    let wts = w["wts"].as_str().expect("wts as a string").to_string();
    assert!(wts.parse::<u64>().unwrap() > (1u64 << 53));
    assert!(a.call_tool("memory_recall", &json!({"query": "Ann", "budget": 300, "min_ts": wts})).is_ok());
    let r = a.call_tool("memory_recall", &json!({"query": "Ann employer", "budget": 300})).unwrap();
    let pack = r["pack"].as_str().unwrap().to_string();
    let m = r["items"][0]["ref"].as_str().unwrap().to_string();
    assert!(r["text"].as_str().unwrap().contains("Acme"));
    let w = a.call_tool("memory_watch", &json!({"entities": ["Ann"]})).unwrap();
    let wid = w["uri"].as_str().unwrap().rsplit('/').next().unwrap().to_string();
    // A later session of the same principal: its pack and its watch work.
    let a2 = Server::session(core.clone(), id("agent-a"));
    assert!(a2.call_tool("memory_expand", &json!({"pack": pack, "ref": m})).is_ok());
    assert!(a2.read_path(&format!("watch/{wid}")).is_ok());
    // Another principal: neither.
    let b = Server::session(core.clone(), id("agent-b"));
    assert!(matches!(b.call_tool("memory_expand", &json!({"pack": pack, "ref": m})), Err(Some(_))));
    assert!(b.read_path(&format!("watch/{wid}")).is_err());
    // A tool outside the session's profiles.
    let ro = Server::session(core, oliviadb_mcp::Identity { profiles: vec![Profile::Read], ..id("agent-c") });
    assert_eq!(ro.call_tool("memory_remember", &json!({})), Err(None));
    let _ = std::fs::remove_dir_all(&d);
}

/// `may_call` (the network API's check before every tool call) grants exactly the tools
/// `tools/list` shows the session, for each set of profiles.
#[test]
fn may_call_matches_the_listed_tools() {
    let d = std::env::temp_dir().join(format!("oliviadb-mcp-maycall-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-3"))).unwrap());
    let all: Vec<String> = Server::tool_catalogue().iter().map(|(_, t)| t["name"].as_str().unwrap().to_string()).collect();
    for profiles in [vec![], vec![Profile::Read], vec![Profile::Memory], vec![Profile::Read, Profile::Memory, Profile::Admin]] {
        let s = Server::new(mem.clone(), "acme", "agent-a", vec![], profiles.clone());
        let listed = s.handle(&req(1, "tools/list", json!({})));
        let mut listed: Vec<String> = listed[0]["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
        let mut granted: Vec<String> = all.iter().filter(|n| s.may_call(n)).cloned().collect();
        listed.sort();
        granted.sort();
        assert_eq!(listed, granted, "{profiles:?}");
    }
    let _ = std::fs::remove_dir_all(&d);
}
