// SPDX-License-Identifier: Apache-2.0
//! The language server over its protocol: the binary is started and spoken to as an editor
//! does (LSP 3.17, `Content-Length` framing). Expected positions are counted by hand in
//! the documents below (0-based lines, UTF-16 columns); hover texts are the IMS
//! equivalents of `spec/schema.md` 2.

use serde_json::{Value, json};
use std::io::{BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

struct Lsp {
    child: Child,
    w: ChildStdin,
    r: BufReader<ChildStdout>,
    id: i64,
}

impl Lsp {
    fn start() -> Lsp {
        let mut child = Command::new(env!("CARGO_BIN_EXE_oliviadb-lsp")).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let w = child.stdin.take().unwrap();
        let r = BufReader::new(child.stdout.take().unwrap());
        let mut l = Lsp { child, w, r, id: 0 };
        let init = l.request("initialize", json!({"processId": null, "rootUri": null, "capabilities": {}}));
        let caps = &init["result"]["capabilities"];
        assert_eq!(
            (caps["hoverProvider"].clone(), caps["definitionProvider"].clone(), caps["documentFormattingProvider"].clone()),
            (json!(true), json!(true), json!(true))
        );
        assert_eq!(caps["textDocumentSync"]["change"], 1);
        l.notify("initialized", json!({}));
        l
    }

    fn send(&mut self, v: &Value) {
        let b = v.to_string();
        write!(self.w, "Content-Length: {}\r\n\r\n{b}", b.len()).unwrap();
        self.w.flush().unwrap();
    }

    fn read(&mut self) -> Value {
        oliviadb_lsp::read_message(&mut self.r).unwrap().expect("a message")
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let id = self.id;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let m = self.read();
            if m["id"] == id {
                return m;
            }
        }
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(&json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    /// Open or change a document: the diagnostics published for it.
    fn set(&mut self, text: &str, open: bool) -> Vec<Value> {
        if open {
            self.notify("textDocument/didOpen", json!({"textDocument": {"uri": URI, "languageId": "olv", "version": 1, "text": text}}));
        } else {
            self.notify("textDocument/didChange", json!({"textDocument": {"uri": URI, "version": 2}, "contentChanges": [{"text": text}]}));
        }
        let m = self.read();
        assert_eq!((m["method"].as_str(), m["params"]["uri"].as_str()), (Some("textDocument/publishDiagnostics"), Some(URI)));
        m["params"]["diagnostics"].as_array().unwrap().clone()
    }

    fn at(&mut self, method: &str, line: u32, character: u32) -> Value {
        self.request(method, json!({"textDocument": {"uri": URI}, "position": {"line": line, "character": character}}))["result"].clone()
    }
}

const URI: &str = "file:///tmp/shop.olv";

// Lines (0-based) are numbered in the comments on the right of the test that uses them.
const SHOP: &str = "schema shop version 1

aggregate Shop {
  key id: string(8)
  1 name: string(20)
  child Item [sku: string(10)] unique {
    1 price: decimal(9,2)
  }
}

index item_by_sku on Shop/Item(sku) unique

profile clerk for service \"clerk\" {
  get    Shop/{id}/**
  lookup item_by_sku -> Shop

}
";

fn range(l1: u32, c1: u32, l2: u32, c2: u32) -> Value {
    json!({"start": {"line": l1, "character": c1}, "end": {"line": l2, "character": c2}})
}

#[test]
fn diagnostics_with_positions() {
    let mut l = Lsp::start();
    assert_eq!(l.set(SHOP, true), Vec::<Value>::new());
    // Line 4 "  1 name: strin(20)": the unknown type `strin` starts at character 10.
    let d = l.set(&SHOP.replace("1 name: string(20)", "1 name: strin(20)"), false);
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0]["range"], range(4, 10, 4, 15), "{d:?}");
    assert_eq!(d[0]["severity"], 1);
    assert!(d[0]["message"].as_str().unwrap().contains("strin"), "{d:?}");
    // A grant on an aggregate the text does not declare: reported at its grant (line 13).
    let d = l.set(&SHOP.replace("get    Shop/{id}/**", "get    Nope/{id}"), false);
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0]["range"]["start"]["line"], 13, "{d:?}");
    assert!(d[0]["message"].as_str().unwrap().contains("Nope"), "{d:?}");
    // Fixed: no diagnostics.
    assert_eq!(l.set(SHOP, false), Vec::<Value>::new());
}

#[test]
fn a_quoted_member_is_marked_whole() {
    let mut l = Lsp::start();
    let text = SHOP.replace("1 name: string(20)", "1 name: \"two words\"");
    let d = l.set(&text, true);
    assert_eq!(d[0]["range"], range(4, 10, 4, 21), "{d:?}");
}

#[test]
fn hover_shows_the_ims_equivalent() {
    let mut l = Lsp::start();
    l.set(SHOP, true);
    // Line 2 "aggregate Shop {": the keyword, then the name.
    let h = l.at("textDocument/hover", 2, 3);
    let v = h["contents"]["value"].as_str().unwrap();
    assert!(v.contains("IMS equivalent: DBD (physical database)"), "{v}");
    assert_eq!(h["range"], range(2, 0, 2, 9));
    let h = l.at("textDocument/hover", 2, 11);
    assert!(h["contents"]["value"].as_str().unwrap().contains("aggregate `Shop`"), "{h}");
    // Line 10 "index item_by_sku on Shop/Item(sku) unique": `Item` at 26..30 is a node type.
    let h = l.at("textDocument/hover", 10, 27);
    let v = h["contents"]["value"].as_str().unwrap();
    assert!(v.contains("node type `Shop/Item`") && v.contains("IMS equivalent: SEGM") && v.contains("child Item [sku: string(10)] unique {"), "{v}");
    // `lookup` (line 14) is PROCSEQ; `unique` (line 5) SEQ,U.
    assert!(l.at("textDocument/hover", 14, 4)["contents"]["value"].as_str().unwrap().contains("PROCSEQ"));
    assert!(l.at("textDocument/hover", 5, 33)["contents"]["value"].as_str().unwrap().contains("SEQ,U"));
    // A field type: `string` in `child Item [sku: string(10)]` (issue 280: it answered null).
    let (line, col) = SHOP.lines().enumerate().find_map(|(i, l)| l.find("string(").map(|c| (i, c + 2))).expect("a string field");
    let v = l.at("textDocument/hover", line as u32, col as u32);
    assert!(v["contents"]["value"].as_str().unwrap().contains("text of at most `n` bytes"), "{v}");
    // White space: nothing.
    assert_eq!(l.at("textDocument/hover", 1, 0), Value::Null);
}

#[test]
fn go_to_definition() {
    let mut l = Lsp::start();
    l.set(SHOP, true);
    // `item_by_sku` in line 14 "  lookup item_by_sku -> Shop" -> line 10, characters 6..17.
    let d = l.at("textDocument/definition", 14, 12);
    assert_eq!((d["uri"].as_str(), d["range"].clone()), (Some(URI), range(10, 6, 10, 17)));
    // `Shop` at the end of line 14 -> the aggregate, line 2, characters 10..14.
    assert_eq!(l.at("textDocument/definition", 14, 26)["range"], range(2, 10, 2, 14));
    // `Item` in line 10 -> the child, line 5, characters 8..12.
    assert_eq!(l.at("textDocument/definition", 10, 27)["range"], range(5, 8, 5, 12));
    // A word nothing declares (`schema`): no answer.
    assert_eq!(l.at("textDocument/definition", 0, 2), Value::Null);
}

#[test]
fn completion_by_context() {
    let mut l = Lsp::start();
    l.set(SHOP, true);
    let labels = |v: &Value| v.as_array().unwrap().iter().map(|i| i["label"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    // Line 15 is the empty line inside the profile.
    let c = l.at("textDocument/completion", 15, 0);
    let ls = labels(&c);
    for w in ["get", "list", "range", "insert", "update", "delete", "lookup", "rows", "mask", "Shop", "Item", "item_by_sku"] {
        assert!(ls.contains(&w.to_string()), "{w} not in {ls:?}");
    }
    assert!(!ls.contains(&"child".to_string()), "{ls:?}");
    let get = c.as_array().unwrap().iter().find(|i| i["label"] == "get").unwrap();
    assert_eq!(get["detail"], "IMS: PCB + SENSEG + PROCOPT G");
    // Line 1 (between statements): the top level; the file has its schema line already (#553).
    let ls = labels(&l.at("textDocument/completion", 1, 0));
    for w in ["aggregate", "index", "profile"] {
        assert!(ls.contains(&w.to_string()), "{w} not in {ls:?}");
    }
    assert!(!ls.contains(&"schema".to_string()), "{ls:?}");
    assert!(!ls.contains(&"get".to_string()));
    // After a field's colon: the types.
    l.set(&SHOP.replace("  1 name: string(20)\n", "  1 name: string(20)\n  2 qty: \n"), false);
    let ls = labels(&l.at("textDocument/completion", 5, 9));
    for w in ["int32", "decimal(", "string(", "timestamp", "enum", "ref"] {
        assert!(ls.contains(&w.to_string()), "{w} not in {ls:?}");
    }
    // Inside the aggregate (line 4 start): node statements.
    l.set(SHOP, false);
    let ls = labels(&l.at("textDocument/completion", 4, 0));
    for w in ["child", "key", "placement", "partition", "variant"] {
        assert!(ls.contains(&w.to_string()), "{w} not in {ls:?}");
    }
}

#[test]
fn formatting() {
    let mut l = Lsp::start();
    let messy = "schema shop version 1\naggregate Shop {   key id: string(8)\n 1 name:   string(20) }\nprofile clerk for service \"clerk\" { get Shop/{id} }\n";
    l.set(messy, true);
    let r = l.request("textDocument/formatting", json!({"textDocument": {"uri": URI}, "options": {"tabSize": 2, "insertSpaces": true}}));
    let edits = r["result"].as_array().unwrap();
    assert_eq!(edits.len(), 1);
    // The edit replaces the whole text (4 lines and the empty one after the last newline).
    assert_eq!(edits[0]["range"], range(0, 0, 4, 0));
    let formatted = edits[0]["newText"].as_str().unwrap().to_string();
    // It is the same schema, and formatting it again changes nothing.
    assert_eq!(oliviadb_schema::load(&formatted).unwrap(), oliviadb_schema::load(messy).unwrap());
    l.set(&formatted, false);
    let r = l.request("textDocument/formatting", json!({"textDocument": {"uri": URI}, "options": {"tabSize": 2, "insertSpaces": true}}));
    assert_eq!(r["result"], json!([]));
    // A text with comments is not formatted (the formatter would drop them): RequestFailed.
    l.set(&format!("// a comment\n{formatted}"), false);
    let r = l.request("textDocument/formatting", json!({"textDocument": {"uri": URI}, "options": {"tabSize": 2, "insertSpaces": true}}));
    assert_eq!(r["error"]["code"], -32803);
    assert!(r["error"]["message"].as_str().unwrap().contains("comments"));
}

#[test]
fn utf16_positions() {
    let mut l = Lsp::start();
    // Line 4 `  1 name: string(20) "😀" strin`: `strin` is character 25 counted in
    // characters, 26 in UTF-16 code units ("😀" is two of them).
    let d = l.set(&SHOP.replace("1 name: string(20)", "1 name: string(20) \"😀\" strin"), true);
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0]["range"], range(4, 26, 4, 31), "{d:?}");
}

#[test]
fn shutdown_and_exit() {
    let mut l = Lsp::start();
    // Unimplemented document and workspace methods return MethodNotFound (-32601) (#921).
    for method in ["textDocument/codeLens", "textDocument/references", "textDocument/rename", "textDocument/documentSymbol"] {
        let r = l.request(method, json!({"textDocument": {"uri": URI}}));
        assert_eq!(r["error"]["code"], -32601, "{method}: {r}");
    }
    assert_eq!(l.request("workspace/nothing", json!({}))["error"]["code"], -32601);
    assert_eq!(l.request("shutdown", Value::Null)["result"], Value::Null);
    l.notify("exit", Value::Null);
    assert_eq!(l.child.wait().unwrap().code(), Some(0));
    // exit without shutdown: 1 (LSP 3.17, "Exit Notification").
    let mut l = Lsp::start();
    l.notify("exit", Value::Null);
    assert_eq!(l.child.wait().unwrap().code(), Some(1));
}

impl Lsp {
    fn raw(&mut self, body: &[u8]) {
        write!(self.w, "Content-Length: {}\r\n\r\n", body.len()).unwrap();
        self.w.write_all(body).unwrap();
        self.w.flush().unwrap();
    }
}

#[test]
fn a_body_that_is_not_json_is_answered_and_the_server_goes_on() {
    // Issue 136. JSON-RPC 2.0, "Error object": -32700 Parse error, id null; the server reads on.
    let mut l = Lsp::start();
    let doc = l.set(SHOP, true);
    assert!(doc.is_empty(), "{doc:?}");
    for body in [
        &b"\xff\xfe not utf-8"[..],
        b"{\"jsonrpc\": \"2.0\", ",
        // A lone surrogate in a text (VS Code can send one when the document holds broken text).
        br#"{"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":"file:///tmp/shop.olv","version":3},"contentChanges":[{"text":"\ud800"}]}}"#,
    ] {
        l.raw(body);
        let m = l.read();
        assert_eq!((m["error"]["code"].clone(), m["id"].clone()), (json!(-32700), Value::Null), "{m}");
    }
    // Still the same server, with the document it had.
    let h = l.at("textDocument/hover", 12, 3);
    assert!(h["contents"]["value"].as_str().unwrap().contains("profile"), "{h}");
}

#[test]
fn a_content_length_beyond_the_cap_ends_the_server_with_a_message_not_an_abort() {
    let mut l = Lsp::start();
    write!(l.w, "Content-Length: 4611686018427387904\r\n\r\n").unwrap();
    l.w.flush().unwrap();
    // Exit code 1 (an abort on allocation would be a signal, no code).
    assert_eq!(l.child.wait().unwrap().code(), Some(1));
}

#[test]
fn requests_before_initialize_and_with_invalid_params_are_errors() {
    // LSP 3.17, "Initialize Request": ServerNotInitialized -32002 until `initialize`;
    // JSON-RPC 2.0: -32602 Invalid params.
    let mut child = Command::new(env!("CARGO_BIN_EXE_oliviadb-lsp")).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let w = child.stdin.take().unwrap();
    let r = BufReader::new(child.stdout.take().unwrap());
    let mut l = Lsp { child, w, r, id: 0 };
    let m = l.request("textDocument/hover", json!({"textDocument": {"uri": URI}, "position": {"line": 0, "character": 0}}));
    assert_eq!(m["error"]["code"], -32002, "{m}");
    let init = l.request("initialize", json!({"processId": null, "rootUri": null, "capabilities": {}}));
    assert!(init.get("error").is_none());
    l.notify("initialized", json!({}));
    for (method, params) in [
        ("textDocument/hover", json!({})),
        ("textDocument/hover", json!({"textDocument": {"uri": URI}, "position": {"line": "x", "character": 0}})),
        ("textDocument/completion", json!({"textDocument": {"uri": 5}, "position": {"line": 0, "character": 0}})),
        ("textDocument/formatting", json!({"textDocument": {}})),
    ] {
        let m = l.request(method, params);
        assert_eq!(m["error"]["code"], -32602, "{method}: {m}");
    }
    assert_eq!(l.request("shutdown", Value::Null)["result"], Value::Null);
}

#[test]
fn help_prints_a_usage_and_exits_zero() {
    let o = Command::new(env!("CARGO_BIN_EXE_oliviadb-lsp")).arg("--help").output().unwrap();
    assert_eq!(o.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&o.stdout).contains("Language Server Protocol"), "{o:?}");
    // Unknown CLI argument exits 2 (#921).
    let bad = Command::new(env!("CARGO_BIN_EXE_oliviadb-lsp")).arg("--bogus").output().unwrap();
    assert_eq!(bad.status.code(), Some(2), "{bad:?}");
}

#[test]
fn hover_on_schema_and_profile_and_lint_diagnostics() {
    // Refs OliviaDB/oliviadb#921: hover on `schema` keyword, publish profile check refusals
    // (severity 1) and schema/profile warnings (severity 2).
    let mut l = Lsp::start();
    let src = "schema shop version 1\n\naggregate Customer {\n  key id: string(8)\n  residency eu\n  1 note: string(5000)\n}\n\nprofile bad for service \"bad\" {\n  list Customer\n}\n";
    let d = l.set(src, true);
    // Profile check error (severity 1): `list Customer` scans without `scan`.
    assert!(d.iter().any(|x| x["severity"] == 1 && x["message"].as_str().unwrap_or("").contains("list Customer")), "{d:?}");
    // Lint warnings (severity 2): residency eu + wide string(5000).
    assert!(d.iter().any(|x| x["severity"] == 2 && x["message"].as_str().unwrap_or("").contains("residency eu")), "{d:?}");
    assert!(d.iter().any(|x| x["severity"] == 2 && x["message"].as_str().unwrap_or("").contains("5000")), "{d:?}");
    // Hover on `schema` at 0:2 returns documentation.
    let h = l.at("textDocument/hover", 0, 2);
    assert!(h["contents"]["value"].as_str().unwrap_or("").starts_with("**schema**"), "{h}");
}

#[test]
fn keywords_have_hover_and_completion_detail_and_the_top_level_offers_declarations_only() {
    // Issue 137. Meanings are those of spec/schema.md 2 and 6 (and docs/schema-language.md).
    let mut l = Lsp::start();
    let text = "schema s version 1\n\naggregate A {\n  key id: string(4)\n  history 7y\n}\n\nprofile p for service \"p\" {\n  consistency strong\n  txn scope cross\n  quota 5 calls / s\n  get A/{id}\n}\n\n";
    l.set(text, true);
    for (line, col, word) in [(4, 3, "history"), (8, 3, "consistency"), (9, 3, "txn"), (10, 3, "quota")] {
        let h = l.at("textDocument/hover", line as u32, col as u32);
        assert!(h["contents"]["value"].as_str().unwrap_or("").starts_with(&format!("**{word}**")), "{word}: {h}");
    }
    // Between declarations: the declaring keywords, no names of the schema.
    let items = l.at("textDocument/completion", 14, 0);
    let labels: Vec<&str> = items.as_array().unwrap().iter().map(|i| i["label"].as_str().unwrap()).collect();
    assert!(labels.contains(&"aggregate") && labels.contains(&"profile"), "{labels:?}");
    assert!(!labels.contains(&"A") && !labels.contains(&"p"), "{labels:?}");
    // Inside a profile the names are still offered (grant paths).
    let items = l.at("textDocument/completion", 11, 7);
    assert!(items.as_array().unwrap().iter().any(|i| i["label"] == "A"), "{items}");
    // Issue 553: the file already has its schema line, so `schema` is not offered again; a file
    // without one is offered it.
    assert!(!labels.contains(&"schema"), "{labels:?}");
    l.set("schema s version 1\n\n", false);
    let items = l.at("textDocument/completion", 1, 0);
    let labels: Vec<&str> = items.as_array().unwrap().iter().map(|i| i["label"].as_str().unwrap()).collect();
    assert!(labels.contains(&"aggregate") && labels.contains(&"index") && labels.contains(&"profile") && !labels.contains(&"schema"), "{labels:?}");
    l.set("\n", false);
    let items = l.at("textDocument/completion", 0, 0);
    assert!(items.as_array().unwrap().iter().any(|i| i["label"] == "schema"), "{items}");
}
