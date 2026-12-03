// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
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
    // Line 1 (between statements): the top level.
    let ls = labels(&l.at("textDocument/completion", 1, 0));
    for w in ["schema", "aggregate", "index", "profile"] {
        assert!(ls.contains(&w.to_string()), "{w} not in {ls:?}");
    }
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
    // A document feature it does not have: null; an unknown method: MethodNotFound.
    let r = l.request("textDocument/codeLens", json!({"textDocument": {"uri": URI}}));
    assert_eq!((r["result"].clone(), r.get("error").is_none()), (Value::Null, true));
    assert_eq!(l.request("workspace/nothing", json!({}))["error"]["code"], -32601);
    assert_eq!(l.request("shutdown", Value::Null)["result"], Value::Null);
    l.notify("exit", Value::Null);
    assert_eq!(l.child.wait().unwrap().code(), Some(0));
    // exit without shutdown: 1 (LSP 3.17, "Exit Notification").
    let mut l = Lsp::start();
    l.notify("exit", Value::Null);
    assert_eq!(l.child.wait().unwrap().code(), Some(1));
}
