// SPDX-License-Identifier: Apache-2.0
//! The `.olv` language: canonical JSON derived by hand from spec/schema.md 3 and the
//! JSON Schema, round trips through the formatter and JSON, errors with positions.

use oliviadb_core::json::Json;
use oliviadb_schema::{canon, fmt, load, parse};

fn bank() -> String {
    std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../spec/schema/examples/bank.olv")).unwrap()
}

fn errs(src: &str) -> Vec<String> {
    load(src).unwrap_err().iter().map(|d| d.to_string()).collect()
}

#[test]
fn canonical_json_by_hand() {
    let src = "schema s version 2
aggregate A root R {
  key k: bytes(4) format 1
  1 f: string(3)
  child C ordered {
    2 g: int16 pii
  }
}
profile p for program \"PGM1\" {
  mode observe
  consistency follower
  get A/{k}
}
";
    // Written from the rules (keys sorted, options and empty lists left out), not from
    // the code's output.
    let want = concat!(
        r#"{"aggregates":[{"name":"A","root":{"children":[{"fields":[{"name":"g","number":2,"pii":"personal","type":"int16"}],"#,
        r#""key_format":1,"name":"C","twins":"ordered"}],"fields":[{"name":"f","number":1,"type":"string(3)"}],"#,
        r#""key":[{"name":"k","type":"bytes(4)"}],"key_format":1,"name":"R","twins":"unique"}}],"name":"s","#,
        r#""profiles":[{"consistency":{"level":"follower"},"grants":[{"path":"A/{k}","verb":"get"}],"mode":"observe","name":"p","#,
        r#""principal":{"id":"PGM1","kind":"program"},"txn_scope":"aggregate"}],"version":2}"#
    );
    let sc = load(src).unwrap();
    assert_eq!(canon::canonical(&sc), want);
    assert_eq!(canon::parse_json(want).unwrap(), sc);
}

#[test]
fn bank_round_trips() {
    let sc = load(&bank()).unwrap_or_else(|e| panic!("{}", oliviadb_schema::report("bank.olv", &e)));
    assert_eq!(sc.aggregates.len(), 2);
    assert_eq!(sc.profiles.len(), 3);
    let text = fmt::format(&sc);
    let again = parse::parse(&text).unwrap();
    assert_eq!(again, sc, "{text}");
    assert_eq!(fmt::format(&again), text, "the formatter is idempotent");
    let j = canon::canonical(&sc);
    assert_eq!(canon::parse_json(&j).unwrap(), sc);
    // The JSON form loads like the text.
    assert_eq!(load(&j).unwrap(), sc);
    // Selected facts read off the example.
    let txn = sc.node("Customer/Account/Txn").unwrap();
    assert_eq!(txn.key.len(), 2);
    assert!(txn.key[0].desc);
    assert_eq!(txn.twins, oliviadb_schema::ir::Twins::Duplicate);
    let kyc = sc.profile("kyc_agent").unwrap();
    assert_eq!(kyc.consistency.level, oliviadb_schema::ir::Level::Follower { max_lag_ms: Some(1000) });
    assert!(kyc.consistency.as_of);
    assert_eq!(kyc.pii_masked, vec!["*"]);
}

#[test]
fn engine_schema_of_an_aggregate() {
    let sc = load(&bank()).unwrap();
    let c = oliviadb_schema::core::core_schema(sc.aggregate("Customer").unwrap(), 0).unwrap();
    let names: Vec<&str> = c.types.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["Customer", "Account", "Txn", "Card", "Note"]);
    // Pre-order codes 0x0100 * (i + 1) (spec/path-keys.md).
    assert_eq!(c.types.iter().map(|t| t.code).collect::<Vec<_>>(), [0x100, 0x200, 0x300, 0x400, 0x500]);
    assert_eq!(c.types[2].parent, Some(1));
    assert_eq!(c.types[2].key_format(), 2);
    assert_eq!(c.types[2].parts.len(), 2);
    assert!(c.types[2].parts[0].desc);
    assert_eq!(c.types[4].key_format(), 1);
    assert_eq!(c.types[4].key_len, 0);
}

#[test]
fn syntax_errors_name_line_and_column() {
    let e = errs("schema s version 1\naggregate A {\n  key k string(3)\n}\n");
    assert_eq!(e, ["3:9: expected ':', found \"string\""]);
    let e = errs("schema s version 1\naggregate A {\n  1 f: strin(3)\n}\n");
    assert!(e[0].starts_with("3:8: unknown type \"strin\""), "{e:?}");
    let e = errs("schema s version 1\nprofile p for service \"x {\n}\n");
    assert_eq!(e, ["2:23: unterminated string (a line ends inside it)"]);
    let e = errs("schema s version 1\naggregate A {\n  key k: string(3)\n  1 kind: string(1)\n  variant on knd { \"A\" { 2 x: date } }\n}\n");
    assert_eq!(e, ["5:14: variant on knd: no field knd declared before it in A"]);
    // A discriminator value in two cases is reported where the second case writes it (#129).
    let e = errs(
        "schema s version 1\naggregate A {\n  key k: string(3)\n  1 kind: string(1)\n  variant on kind {\n    \"A\" { 2 x: date }\n    \"B\", \"A\" { 3 y: date }\n  }\n}\n",
    );
    assert_eq!(e.len(), 1, "{e:?}");
    assert!(e[0].starts_with("7:10: A: discriminator value \"A\" in two cases"), "{e:?}");
    let e = errs("schema s version 1\naggregate A {\n  key k: string(3)\n  child B [x: int32] ordered {}\n}\n");
    assert!(e[0].starts_with("4:22: ordered: a keyed type"), "{e:?}");
    let e = errs("aggregate A { key k: string(3) }\nschema s version 1\n");
    assert_eq!(e, ["2:1: the schema line must come first"]);
}

#[test]
fn checks_name_the_declaration() {
    let src = "schema s version 1
aggregate A {
  key k: string(3)
  1 f: string(2)
  child B [x: int32] unique {
    1 y: string(1)
    2 y: date
  }
}
profile p for service \"svc\" {
  get A/{k} fields(f)
  get A/{k}/C/{c}
  list A/{k}/B by y
  update A/{k}/B
  rows A where nope = \"1\"
  mask A.g redact
  txn scope cross
}
";
    let e = errs(src);
    let want = [
        "7:5: B: two fields named y",
        "12:3: profile p: get A/{k}/C/{c}: A has no child type C",
        "14:3: profile p: update A/{k}/B: update names one node: end the path with a key ({name} or *)",
        "15:3: profile p: rows on A: A has no field nope",
        "16:3: profile p: mask A.g: A has no field g",
    ];
    for w in want {
        assert!(e.iter().any(|x| x == w), "missing {w:?} in {e:#?}");
    }
    // `list ... by y` parses (by belongs to range and search) and y is a field of B.
    assert_eq!(e.len(), want.len(), "{e:#?}");
}

/// `txn scope cross` (spec/schema.md 6.2, 7): services with `max` and `on`; agents only
/// through `propose`; programs without bounds.
#[test]
fn cross_scope_checks() {
    let head = "schema s version 1
aggregate A {
  key k: string(3)
  1 f: string(2)
}
aggregate B {
  key k: string(3)
}
";
    // A service: allowed, with its bounds, and the formatter keeps them.
    let ok = format!("{head}profile svc for service \"svc\" {{\n  txn scope cross max 4 records on (A, B)\n  update A/{{k}} fields(f)\n}}\n");
    let sc = load(&ok).unwrap_or_else(|e| panic!("{}", oliviadb_schema::report("ok", &e)));
    let p = &sc.profiles[0];
    assert_eq!((p.cross_aggregate, p.txn_max_records, p.txn_on.clone()), (true, Some(4), vec!["A".to_string(), "B".into()]));
    let text = fmt::format(&sc);
    assert!(text.contains("  txn scope cross max 4 records on (A, B)\n"), "{text}");
    assert_eq!(parse::parse(&text).unwrap(), sc);
    // Canonical JSON, written from the JSON Schema's members: txn_max_records, txn_on.
    let j = canon::canonical(&sc);
    assert!(j.contains(r#""txn_max_records":4,"txn_on":["A","B"],"txn_scope":"cross""#), "{j}");
    assert_eq!(canon::parse_json(&j).unwrap(), sc);
    let bad = j.replace(r#""txn_scope":"cross""#, r#""txn_scope":"aggregate""#);
    assert_eq!(canon::parse_json(&bad).unwrap_err(), "profiles[0](svc): txn_max_records and txn_on need txn_scope cross");
    // Without bounds: neither member.
    let sc = load(&format!("{head}profile svc for service \"svc\" {{\n  txn scope cross\n  update A/{{k}} fields(f)\n}}\n")).unwrap();
    assert_eq!((sc.profiles[0].txn_max_records, sc.profiles[0].txn_on.len()), (None, 0));
    assert!(!canon::canonical(&sc).contains("txn_max"));

    // An agent with a direct write: refused, naming propose.
    let e = errs(&format!("{head}profile ag for agent \"ag\" {{\n  txn scope cross\n  update A/{{k}} fields(f)\n}}\n"));
    assert_eq!(
        e,
        [
            "9:9: profile ag: an agent writes several records in one transaction only through propose: make `update A/{k}` a `propose update A/{k}`, or use txn scope aggregate"
        ]
    );
    // An agent with the scope and no propose grant (issue 129): the scope can never be used.
    let e = errs(&format!("{head}profile ag for agent \"ag\" {{\n  txn scope cross\n  get A/{{k}}\n}}\n"));
    assert_eq!(e, ["9:9: profile ag: txn scope cross is never used: an agent writes only through propose and this profile has no propose grant"]);
    // An agent whose writes are all proposed: allowed.
    load(&format!("{head}profile ag for agent \"ag\" {{\n  txn scope cross\n  get A/{{k}}\n  propose update A/{{k}} fields(f)\n}}\n")).unwrap();
    // A program: cross, but no bounds.
    let e = errs(&format!("{head}profile pg for program \"PGM\" {{\n  txn scope cross max 3 records\n  get A/{{k}}\n}}\n"));
    assert_eq!(e, ["9:9: profile pg: a program's transaction is its DL/I sync point; txn scope cross takes no max or on here"]);
    // `on` names aggregates, once each.
    let e = errs(&format!("{head}profile svc for service \"svc\" {{\n  txn scope cross on (A, C, A)\n  get A/{{k}}\n}}\n"));
    assert_eq!(e, ["9:9: profile svc: txn scope cross on (C): no aggregate of that name", "9:9: profile svc: txn scope cross on (A): named twice"]);
    // Syntax: max takes at least 2, then `records`; bounds only after cross.
    for (src, want) in [
        ("txn scope cross max 1 records", "10:3: txn scope cross max 1 records: at least 2 (one record is txn scope aggregate)"),
        ("txn scope cross max 3", "11:1: expected 'records'"),
        ("txn scope aggregate max 3 records", "10:23: unknown profile statement \"max\""),
    ] {
        let e = parse::parse(&format!("{head}profile svc for service \"svc\" {{\n  {src}\n}}\n")).unwrap_err();
        let got = format!("{}:{}: {}", e.line, e.col, e.msg);
        assert!(got.starts_with(want), "{src}: {got}");
    }
}

/// `approve proposals of` (spec/schema.md 6.3): a service or program approves the proposals of
/// agent profiles that have propose grants; round trips through the formatter and JSON.
#[test]
fn approve_proposals_checks() {
    let head = "schema s version 1
aggregate A {
  key k: string(3)
  1 f: string(2)
}
profile ag for agent \"ag\" {
  propose update A/{k}
}
profile ag2 for agent \"ag2\" {
  get A/{k}
}
";
    let ok = format!("{head}profile boss for service \"boss\" {{\n  approve proposals of ag\n  get A/{{k}}\n}}\n");
    let sc = load(&ok).unwrap_or_else(|e| panic!("{}", oliviadb_schema::report("ok", &e)));
    assert_eq!(sc.profiles[2].approves, ["ag"]);
    let text = fmt::format(&sc);
    assert!(text.contains("  approve proposals of ag\n"), "{text}");
    assert_eq!(parse::parse(&text).unwrap(), sc);
    let j = canon::canonical(&sc);
    assert!(j.contains(r#""approves":["ag"]"#), "{j}");
    assert_eq!(canon::parse_json(&j).unwrap(), sc);
    // Several, comma separated.
    let two = format!("{head}profile boss for service \"boss\" {{\n  approve proposals of ag, ag\n}}\n");
    assert_eq!(errs(&two), ["12:9: profile boss: approve proposals of ag: named twice"]);
    for (stmt, want) in [
        ("approve proposals of nobody", "profile boss: approve proposals of nobody: no profile of that name"),
        ("approve proposals of ag2", "profile boss: approve proposals of ag2: ag2 has no propose grant"),
        ("approve proposals of boss", "profile boss: approve proposals of boss: boss is not an agent profile"),
    ] {
        let e = errs(&format!("{head}profile boss for service \"boss\" {{\n  {stmt}\n}}\n"));
        assert_eq!(e.len(), 1, "{e:?}");
        assert!(e[0].ends_with(want), "{e:?}");
    }
    // An agent does not approve.
    let e = errs(&format!("{head}profile ag3 for agent \"ag3\" {{\n  approve proposals of ag\n}}\n"));
    assert!(e[0].ends_with("profile ag3: an agent does not approve proposals; `approve proposals of` is for a service profile"), "{e:?}");
    // A program may (a person's tool is a service; a program is not an agent).
    load(&format!("{head}profile pg for program \"PGM\" {{\n  approve proposals of ag\n  get A/{{k}}\n}}\n")).unwrap();
}

#[test]
fn json_refuses_unknown_members() {
    let e = canon::parse_json(r#"{"name":"s","version":1,"colour":"red"}"#).unwrap_err();
    assert_eq!(e, "schema: unknown member colour");
    let e = canon::parse_json(r#"{"name":"s","version":1,"aggregates":[{"name":"A","root":{"name":"A","key_format":3,"twins":"unique"}}]}"#).unwrap_err();
    assert_eq!(e, "aggregates[0](A).root(A).key_format: 3 (1 or 2)");
}

#[test]
fn names_that_need_quotes() {
    // IMS names with national characters are plain; other names are quoted.
    let src = "schema s version 1\naggregate `my db` root CUST#1 {\n  key `ims`: bytes(2) format 1\n  1 `a b`: string(1)\n}\n";
    let sc = load(src).unwrap();
    assert_eq!(sc.aggregates[0].name, "my db");
    assert_eq!(sc.aggregates[0].root.name, "CUST#1");
    let t = fmt::format(&sc);
    assert!(t.contains("aggregate `my db` root CUST#1 {") && t.contains("key `ims`: bytes(2) format 1") && t.contains("1 `a b`: string(1)"), "{t}");
    assert_eq!(parse::parse(&t).unwrap(), sc);
}

#[test]
fn ims_extensions_are_kept_verbatim() {
    let src = "schema s version 1
aggregate DB1 root SEG1 {
  ims aggregate {\"access\":\"HIDAM\",\"rmname\":null}
  key K1: bytes(8) format 1
  ims {\"bytes\":40,\"rules\":\"LLL\"}
  1 K1: string(8) ims {\"start\":1,\"seq\":\"U\"}
}
";
    let sc = load(src).unwrap();
    let a = &sc.aggregates[0];
    assert_eq!(a.ims, Some(Json::parse("{\"access\":\"HIDAM\",\"rmname\":null}").unwrap()));
    assert_eq!(a.root.ims.as_ref().and_then(|j| j.get("bytes")).and_then(|b| b.as_int()), Some(40));
    assert_eq!(a.root.fields[0].ims.as_ref().and_then(|j| j.get("seq")).and_then(|b| b.as_str()), Some("U"));
    assert_eq!(parse::parse(&fmt::format(&sc)).unwrap(), sc);
}

#[test]
fn database_and_psb_are_synonyms() {
    let a = load("schema s version 1\ndatabase A { key k: string(1) }\npsb p for program \"P\" { get A/{k} }\n").unwrap();
    let b = load("schema s version 1\naggregate A { key k: string(1) }\nprofile p for program \"P\" { get A/{k} }\n").unwrap();
    assert_eq!(a, b);
}

/// `listing index [include (fields)]` (spec/schema.md 4.8, IR `listing_index`): canonical
/// JSON written from the spec's rules, round trips through the formatter and the JSON, and a
/// field that is not the type's is refused.
#[test]
fn listing_indexes() {
    let src = "schema s version 1
aggregate A {
  key k: string(4)
  1 f: string(3)
  2 g: int16
  listing index include (f)
  child C [n: int16] unique {
    1 h: string(2)
    listing index
  }
}
";
    let s = load(src).unwrap();
    let j = canon::to_json(&s).canonical();
    assert!(j.contains(r#""listing_index":{"include":["f"]}"#), "{j}");
    assert!(j.contains(r#""listing_index":{}"#), "{j}");
    let again = parse::parse(&fmt::format(&s)).unwrap();
    assert_eq!(again, s);
    assert_eq!(canon::from_json(&Json::parse(&j).unwrap()).unwrap(), s);
    let e = errs(&src.replace("include (f)", "include (f, x)"));
    assert!(e.iter().any(|m| m.contains("listing index include (x): no such field")), "{e:?}");
    let e = errs(&src.replace("include (f)", "include (f, f)"));
    assert!(e.iter().any(|m| m.contains("include (f) twice")), "{e:?}");
}

/// `mask T.f partial(N, fixed)` (issue 24): a mask that shows the last N characters after a
/// fixed `***`. It reads, formats and round-trips through the canonical JSON as a mask of its
/// own, distinct from `partial(N)`; a missing or other word after the comma is an error.
#[test]
fn a_fixed_length_partial_mask_round_trips() {
    let src = "schema s version 1\naggregate Customer {\n  key id: string(4)\n  1 name: string(20)\n  2 tax: string(12)\n}\nprofile p for service \"svc\" {\n  get Customer/{id}\n  mask Customer.name partial(4, fixed)\n  mask Customer.tax partial(4)\n}\n";
    let sc = load(src).unwrap_or_else(|e| panic!("{}", oliviadb_schema::report("m.olv", &e)));
    let how: Vec<_> = sc.profile("p").unwrap().masks.iter().map(|m| m.how.clone()).collect();
    assert_eq!(how, [oliviadb_schema::ir::MaskHow::PartialFixed(4), oliviadb_schema::ir::MaskHow::Partial(4)]);
    let text = fmt::format(&sc);
    assert!(text.contains("mask Customer.name partial(4, fixed)") && text.contains("mask Customer.tax partial(4)\n"), "{text}");
    assert_eq!(parse::parse(&text).unwrap(), sc);
    let j = canon::canonical(&sc);
    assert!(j.contains("\"fixed\":true"), "{j}");
    assert_eq!(canon::parse_json(&j).unwrap(), sc);
    for bad in ["partial(4, fix)", "partial(4,)", "partial(4, fixed, fixed)"] {
        assert!(!errs(&src.replace("partial(4, fixed)", bad)).is_empty(), "{bad}");
    }
}

/// Two enum members with one stored value are refused (issue 124): the second would read back
/// as the first. Member names were already refused when repeated.
#[test]
fn an_enum_stored_value_used_by_two_members_is_refused() {
    let src = "schema s version 1
aggregate X {
  key id: string(4)
  1 e: enum { a = \"A\", b = \"A\" }
}
";
    let e = errs(src);
    assert_eq!(e, ["4:3: X.e: enum stored value \"A\" twice (a, b)"], "{e:#?}");
    let ok = "schema s version 1
aggregate X {
  key id: string(4)
  1 e: enum { a = \"A\", b = \"B\" }
}
";
    assert!(load(ok).is_ok());
}

/// Declarations that can never work are errors of `schema check` (issue 129): the server would
/// start and then refuse every request, or hold a proposal nobody can approve. Each message
/// follows from the rule it names: `propose` is the agent's way to write and `approve proposals
/// of` names agent profiles (spec/schema.md 6.3); a data subject is the root key
/// (spec/schema.md 3, `subject`); a width of 0 holds nothing.
#[test]
fn declarations_that_can_never_work_are_refused() {
    let e = errs(
        "schema s version 1
aggregate A {
  key a: string(2), b: string(2)
  subject a
  history 0d
  1 z: string(0)
  2 q: bytes(0)
}
profile svc for service \"svc\" {
  propose update A/{a}/{b}
  update A/{a}/{b} fields(z) except A.z
}
",
    );
    for want in [
        "A: subject needs a root key of one part, this one has 2",
        "A: history \"0d\" keeps nothing: use a duration above zero",
        "A.z: a fixed width of 0 holds nothing",
        "A.q: a fixed width of 0 holds nothing",
        "profile svc: `propose update A/{a}/{b}` is for agent profiles; a service writes with `update A/{a}/{b}`",
        "profile svc: update A/{a}/{b}: fields(z) and except name z, which contradict",
    ] {
        assert!(e.iter().any(|x| x.ends_with(want)), "missing {want:?} in {e:#?}");
    }
    // Two declarations of one thing are syntax errors at the second.
    let twice = load("schema s version 1\naggregate A {\n  key a: string(2)\n  history 1d\n  history 2d\n}\n").unwrap_err();
    assert!(twice[0].to_string().contains("history is declared twice"), "{twice:?}");
    let twice =
        load("schema s version 1\naggregate A { key a: string(2) }\nprofile p for service \"p\" {\n  txn scope aggregate\n  txn scope cross\n}\n").unwrap_err();
    assert!(twice[0].to_string().contains("txn scope is declared twice"), "{twice:?}");
}

/// A key part of width 0 holds nothing either, and a wide string or bytes field of a variant case
/// is as wide in every node as any other (issue 129).
#[test]
fn a_zero_width_key_part_is_refused_and_a_wide_variant_field_is_warned_of() {
    let e = errs("schema s version 1\naggregate A {\n  key k: string(0)\n  child B [n: bytes(0)] { 1 x: int32 }\n}\n");
    for want in ["A.k: a fixed width of 0 holds nothing", "B.n: a fixed width of 0 holds nothing"] {
        assert!(e.iter().any(|x| x.ends_with(want)), "missing {want:?} in {e:#?}");
    }
    let s =
        load("schema s version 1\naggregate A {\n  key k: string(3)\n  1 kind: string(1)\n  variant on kind {\n    \"A\" { 2 big: string(9000) }\n  }\n}\n")
            .unwrap();
    let w = oliviadb_schema::lint::warnings(&s);
    assert!(w.iter().any(|x| x.contains("A.big: a fixed width of 9000 bytes")), "{w:?}");
}

/// `consistency follower max_lag 0s` is a profile that nearly every follower refuses (issue 160).
#[test]
fn a_follower_lag_of_zero_is_warned_of() {
    let src = |lag: &str| {
        format!(
            "schema s version 1\naggregate A {{ key k: string(3) }}\nprofile r for service \"r\" {{\n  consistency follower max_lag {lag}\n  get A/{{k}}\n}}\n"
        )
    };
    let w = oliviadb_schema::lint::warnings(&load(&src("0s")).unwrap());
    assert!(w.iter().any(|x| x.starts_with("profile r: consistency follower max_lag 0s")), "{w:?}");
    let w = oliviadb_schema::lint::warnings(&load(&src("1s")).unwrap());
    assert!(w.iter().all(|x| !x.contains("max_lag")), "{w:?}");
}

/// `schema check` applies the limit the server applies when it opens an aggregate (254 node
/// types; issue 137), naming the aggregate, the count and the limit; and a schema nested far
/// beyond it is a syntax error, not a stack overflow (issue 136).
#[test]
fn the_node_type_limit_is_checked_and_deep_nesting_is_refused() {
    let mut src = String::from("schema s version 1\naggregate Big {\n  key id: string(4)\n");
    for i in 0..300 {
        src.push_str(&format!("  child C{i} ordered {{ 1 v: string(2) }}\n"));
    }
    src.push_str("}\n");
    let e = errs(&src);
    assert_eq!(e.len(), 1, "{e:#?}");
    assert!(e[0].contains("Big: 301 node types, at most 254 in one aggregate"), "{e:#?}");
    let mut deep = String::from("schema s version 1\naggregate D {\n  key id: string(4)\n");
    for i in 0..20_000 {
        deep.push_str(&format!("child N{i} ordered {{\n"));
    }
    let e = errs(&deep);
    assert!(e.iter().any(|m| m.contains("nested more than 254 deep")), "{e:#?}");
    let mut ok = String::from("schema s version 1\naggregate A {\n  key id: string(4)\n");
    for i in 0..253 {
        ok.push_str(&format!("child N{i} ordered {{\n"));
    }
    ok.push_str(&"}\n".repeat(254));
    assert!(load(&ok).is_ok(), "254 types, 253 deep");
}

// ---- constructs that never work (issue 258) ----

const TWO: &str = "schema s version 1
aggregate A {
  key id: string(4)
  1 name: string(8)
}
profile one for service \"svc\" {
  get A/{id}
}
profile two for service \"svc\" {
  list A limit 10
}
";

/// A second profile for the same principal could never take effect (the first wins, the later grants
/// answer 403): refused, naming both. The same id for another kind of principal is another principal.
#[test]
fn two_profiles_for_one_principal_are_refused() {
    let e = errs(TWO);
    assert!(e.iter().any(|m| m.contains("profile two") && m.contains("already has profile one")), "{e:?}");
    assert!(load(&TWO.replace("profile two for service", "profile two for agent")).is_ok());
    assert!(load(&TWO.replace("\"svc\" {\n  list", "\"other\" {\n  list")).is_ok());
}

/// A mask or except on a key part hides nothing (the key is in every path), so a new schema with one
/// is refused and a deployed one opens with a warning (spec/schema.md 6); a listing limit above the
/// server's 1000 is capped and passes with a warning.
#[test]
fn a_mask_on_a_key_is_refused_in_a_new_schema_and_a_list_limit_above_the_cap_is_warned_of() {
    let src = "schema s version 1
aggregate A {
  key id: string(4)
  1 name: string(8)
}
profile p for service \"svc\" {
  get A/{id}
  list A limit 100000
  mask A.id redact
}
";
    let w = oliviadb_schema::lint::warnings(&load(src).unwrap());
    let deploy = oliviadb_schema::check::deploy_problems(&load(src).unwrap());
    assert!(deploy.iter().any(|p| p.msg.contains("mask A.id") && p.msg.contains("part of the key")), "{deploy:?}");
    let refused = oliviadb_schema::load_new(src, &Default::default()).unwrap_err();
    assert!(refused.iter().any(|d| d.line == 9 && d.msg.contains("mask A.id")), "{refused:?}");
    let except = src.replace("  mask A.id redact\n", "").replace("get A/{id}", "get A/{id} except A.id");
    let refused = oliviadb_schema::load_new(&except, &Default::default()).unwrap_err();
    assert!(refused.iter().any(|d| d.line == 7 && d.msg.contains("except A.id")), "{refused:?}");
    assert!(w.iter().any(|m| m.contains("list A limit 100000") && m.contains("at most 1000 nodes")), "{w:?}");
    let ok = load(&src.replace("100000", "1000").replace("  mask A.id redact\n", "  mask A.name redact\n")).unwrap();
    assert!(oliviadb_schema::lint::warnings(&ok).is_empty());
}

// Partial index conditions (issue 217; spec/schema.md 3 and 7): the grammar, the round trip
// through the formatter and the canonical JSON, and the refusals.
#[test]
fn partial_index_condition_round_trips() {
    let src = "schema o version 1
aggregate A {
  key id: string(4)
  1 s: enum { open = \"O\", closed = \"C\" }
  2 n: int32
  3 f: bool
  4 note: string(5) optional
}
index i1 on A(id) where s = open unique
index i2 on A(id) where s in (open, closed)
index i3 on A(id) where n != 3
index i4 on A(id) where f = true
index i5 on A(id) where note is present async
";
    let sc = load(src).unwrap_or_else(|e| panic!("{}", oliviadb_schema::report("partial", &e)));
    let text = fmt::format(&sc);
    for l in ["where s = \"open\" unique", "where s in (\"open\", \"closed\")", "where n != 3", "where f = true", "where note is present async"] {
        assert!(text.contains(l), "{l} in\n{text}");
    }
    let again = load(&text).unwrap_or_else(|e| panic!("{}", oliviadb_schema::report("again", &e)));
    assert_eq!(sc, again);
    let j = canon::to_json(&sc);
    assert_eq!(canon::from_json(&j).unwrap(), sc);
}

#[test]
fn partial_index_condition_is_checked() {
    let head = "schema o version 1
aggregate A {
  key id: string(4)
  1 s: enum { open = \"O\", closed = \"C\" }
  2 t: text
  3 d: decimal(5,2)
}
";
    for (cond, why) in [("where nope = 1", "not a field"), ("where s = shut", "not a value"), ("where t = \"x\"", "text"), ("where d = 1", "decimal")] {
        let src = format!("{head}index i on A(id) {cond}\n");
        assert!(load(&src).is_err(), "{why}: {cond} accepted");
    }
    let src = format!("{head}index v vector on A(id) where s = open\n");
    assert!(load(&src).is_err(), "a vector index with where");
}

// Expression index parts (issue 218; spec/schema.md 3): the grammar, the round trip through the
// formatter and the canonical JSON, and the refusals.
#[test]
fn expression_index_parts_round_trip() {
    let src = "schema o version 1
aggregate A {
  key id: string(4)
  1 email: string(40)
  2 at: timestamp
  3 on: date
}
index i1 on A(lower(email)) unique
index i2 on A(prefix(email, 3), date(at) desc)
index i3 on A(year(on), month(at), day(at))
index i4 on A(upper(trim(email)))
";
    // Functions do not nest.
    assert!(load(src).is_err());
    let src = src.replace("upper(trim(email))", "trim(email)");
    let sc = load(&src).unwrap_or_else(|e| panic!("{}", oliviadb_schema::report("expr", &e)));
    let text = fmt::format(&sc);
    for l in ["(lower(email)) unique", "(prefix(email, 3), date(at) desc)", "(year(on), month(at), day(at))"] {
        assert!(text.contains(l), "{l} in\n{text}");
    }
    assert_eq!(sc, load(&text).unwrap());
    let j = canon::to_json(&sc);
    assert_eq!(canon::from_json(&j).unwrap(), sc);
    assert!(canon::canonical(&sc).contains(r#"{"arg":3,"field":"email","func":"prefix"}"#), "{}", canon::canonical(&sc));
}

#[test]
fn expression_index_parts_are_checked() {
    let head = "schema o version 1
aggregate A {
  key id: string(4)
  1 email: string(40)
  2 at: timestamp
  3 on: date
  4 n: int32
  5 t: text
}
";
    for (part, why) in [
        ("lower(n)", "a string function of an int"),
        ("lower(t)", "text"),
        ("date(on)", "date() takes a timestamp"),
        ("year(email)", "a date function of a string"),
        ("prefix(email, 0)", "length 0"),
        ("prefix(email, 256)", "length above 255"),
        ("prefix(email)", "no length"),
        ("lower(email, 3)", "a number for lower"),
        ("lower(nope)", "no such field"),
        ("round(n)", "no such function"),
    ] {
        let src = format!("{head}index i on A({part})\n");
        assert!(load(&src).is_err(), "{why}: {part} accepted");
    }
    let src = format!("{head}index v vector on A(lower(email))\n");
    assert!(load(&src).is_err(), "a function in a vector index");
}

// Full-text indexes (issue 220; spec/schema.md 3): the grammar, the round trip through the
// formatter and the canonical JSON, and the refusals.
#[test]
fn text_index_round_trips_and_is_checked() {
    let head = "schema o version 1
aggregate A {
  key id: string(4)
  1 name: string(40)
  2 body: text
  3 n: int32
  4 email: string(80) pii
}
";
    let src = format!("{head}index t text on A(name, body) language en\n");
    let sc = load(&src).unwrap();
    let ix = sc.index("t").unwrap();
    assert!(ix.text.as_ref().is_some_and(|t| t.language == "en") && ix.asynchronous && ix.vector.is_none() && !ix.ordered());
    let printed = oliviadb_schema::fmt::format(&sc);
    assert!(printed.contains("index t text on A(name, body) language en"), "{printed}");
    assert_eq!(load(&printed).unwrap(), sc);
    assert_eq!(canon::from_json(&canon::to_json(&sc)).unwrap(), sc);
    // The language is optional and defaults to en; `none` is the other one.
    assert_eq!(load(&format!("{head}index t text on A(body)\n")).unwrap().index("t").unwrap().text.as_ref().unwrap().language, "en");
    assert!(load(&format!("{head}index t text on A(body) language none\n")).is_ok());
    assert!(load(&format!("{head}index t text on A(email pii)\n")).is_ok());
    for (decl, why) in [
        ("index t text on A(n)", "an int field"),
        ("index t text on A(nope)", "no such field"),
        ("index t text on A(email)", "personal data without pii"),
        ("index t text on A(body) language klingon", "unknown language"),
        ("index t text on A(lower(name))", "a function"),
        ("index t text on A(name, name)", "a field twice"),
        ("index t text on A(body desc)", "desc"),
        ("index t text on A(body) where n = 1", "where"),
    ] {
        assert!(load(&format!("{head}{decl}\n")).is_err(), "{why}: {decl} accepted");
    }
}

#[test]
fn auto_key_parts_and_times_round_trip_and_are_checked() {
    // spec/schema.md 4.11: canonical JSON has "auto": true on the key part and "auto_time": true on the field.
    let src = "schema s version 1
aggregate A {
  key id: string(4)
  child P [seq: int64 auto per_parent] unique {
    1 at: timestamp auto commit_time
  }
}
";
    let sc = load(src).unwrap();
    let json = canon::canonical(&sc);
    assert!(json.contains(r#""key":[{"auto":true,"name":"seq","type":"int64"}]"#), "{json}");
    assert!(json.contains(r#"{"auto_time":true,"name":"at","number":1,"type":"timestamp"}"#), "{json}");
    assert_eq!(canon::parse_json(&json).unwrap(), sc);
    assert!(fmt::format(&sc).contains("[seq: int64 auto per_parent]") && fmt::format(&sc).contains("1 at: timestamp auto commit_time"));
    // Refused: a non-integer part, a part that is not last, a time that is not a timestamp.
    let e = errs("schema s version 1\naggregate A {\n  key id: string(4)\n  child P [a: int64 auto per_parent, b: int64] unique {\n    1 x: int32\n  }\n}\n");
    assert!(e.iter().any(|m| m.contains("auto per_parent")), "{e:?}");
    let e = errs("schema s version 1\naggregate A {\n  key id: string(4) auto per_parent\n  1 x: int32\n}\n");
    assert!(e.iter().any(|m| m.contains("auto per_parent")), "{e:?}");
    let e = errs("schema s version 1\naggregate A {\n  key id: string(4)\n  1 x: int32 auto commit_time\n}\n");
    assert!(e.iter().any(|m| m.contains("auto commit_time")), "{e:?}");
}

#[test]
fn a_profile_idempotency_keep_round_trips_and_is_checked() {
    // spec/schema.md 6.4: canonical JSON member "idempotency", the duration as written.
    let src = "schema s version 1
aggregate A {
  key id: string(4)
  1 x: int32
}
profile p for service \"svc\" {
  idempotency keep 7d
  insert A
}
";
    let sc = load(src).unwrap();
    assert_eq!(sc.profiles[0].idempotency.as_deref(), Some("7d"));
    let j = canon::canonical(&sc);
    assert!(j.contains(r#""idempotency":"7d""#), "{j}");
    assert_eq!(canon::parse_json(&j).unwrap(), sc);
    assert!(fmt::format(&sc).contains("idempotency keep 7d"));
    let e = errs(&src.replace("7d", "0s"));
    assert!(e.iter().any(|m| m.contains("above zero")), "{e:?}");
}

#[test]
fn rows_via_round_trips_and_names_a_ref_field_of_a_restricted_type() {
    // spec/schema.md 6.5: canonical JSON {"on": ..., "via": field}.
    let src = "schema s version 1
aggregate C {
  key id: string(4)
  1 b: string(4)
}
aggregate P {
  key id: string(4)
  1 c: ref C
  2 x: int32
}
profile p for service \"svc\" {
  rows C where b = \"B1\"
  rows P via c
  get C/{id}
  get P/{id}
}
";
    let sc = load(src).unwrap();
    assert_eq!(sc.profiles[0].rows[1].via.as_deref(), Some("c"));
    let j = canon::canonical(&sc);
    assert!(j.contains(r#"{"on":"P","via":"c"}"#), "{j}");
    assert_eq!(canon::parse_json(&j).unwrap(), sc);
    assert!(fmt::format(&sc).contains("rows P via c"));
    let e = errs(&src.replace("via c", "via x"));
    assert!(e.iter().any(|m| m.contains("is not a ref field")), "{e:?}");
    let e = errs(&src.replace("  rows C where b = \"B1\"\n", ""));
    assert!(e.iter().any(|m| m.contains("no rows rule on C")), "{e:?}");
}

#[test]
fn on_erase_round_trips_is_left_out_of_the_canonical_form_when_keep_and_seal_is_refused() {
    // OliviaDB/oliviadb#331: `ref X on delete R on erase cascade`; the default (keep) is not
    // written, so the canonical form and hash of an existing schema do not change.
    let src = "schema s version 1
aggregate C {
  key id: string(4)
  subject id
}
aggregate P {
  key id: string(4)
  1 c: ref C on delete restrict on erase cascade
}
";
    let sc = load(src).unwrap();
    let j = canon::canonical(&sc);
    assert!(j.contains(r#""on_erase":"cascade""#), "{j}");
    assert_eq!(canon::parse_json(&j).unwrap(), sc);
    let f = fmt::format(&sc);
    assert!(f.contains("ref C on delete restrict on erase cascade"), "{f}");
    assert_eq!(load(&f).unwrap(), sc);
    // The other order, and `on erase` alone.
    assert_eq!(load(&src.replace("on delete restrict on erase cascade", "on erase cascade on delete restrict")).unwrap(), sc);
    assert_eq!(load(&src.replace("on delete restrict on erase cascade", "on erase cascade")).unwrap(), sc);
    let keep = load(&src.replace(" on erase cascade", "")).unwrap();
    assert!(!canon::canonical(&keep).contains("on_erase"));
    let e = errs(&src.replace("cascade", "seal"));
    assert!(e.iter().any(|m| m.contains("on erase seal") && m.contains("not supported")), "{e:?}");
}

#[test]
fn on_erase_cascade_needs_a_subject_aggregate_as_target() {
    let src = "schema s version 1
aggregate C {
  key id: string(4)
}
aggregate P {
  key id: string(4)
  1 c: ref C on erase cascade
}
";
    let e = errs(src);
    assert!(e.iter().any(|m| m.contains("on erase cascade needs a target aggregate that declares a subject")), "{e:?}");
    assert!(load(&src.replace("key id: string(4)\n}\naggregate P", "key id: string(4)\n  subject id\n}\naggregate P")).is_ok());
}

/// A `ref` statement (a relationship without a field) in an aggregate with typed keys is served
/// with 501 for the whole aggregate: refused when the schema is checked (issue 258). The same
/// statement in an imported DL/I definition (format 1 keys) is the logical relationship it
/// stands for and stays.
#[test]
fn a_ref_statement_in_a_native_aggregate_is_refused() {
    let src = "schema s version 1
aggregate B {
  key id: string(4)
  1 name: string(8)
}
aggregate A {
  key id: string(4)
  ref Rel -> B
  1 name: string(8)
}
";
    let e = errs(src);
    assert!(e.iter().any(|m| m.contains("ref statements") && m.contains("declare a ref field")), "{e:?}");
    let fixed = src.replace("  ref Rel -> B\n", "");
    assert!(load(&fixed).is_ok());
}

/// What the language page marks "recorded, not acted on" or "accepted" passes the check with a
/// warning each: residency, placement, partition, tier, and a group of a native aggregate.
#[test]
fn constructs_that_are_recorded_and_not_acted_on_are_warned_of() {
    let src = "schema s version 1
aggregate A {
  key id: string(4)
  residency eu
  placement hash(id) buckets 7
  partition by range(id)
  1 name: string(8)
  child C [n: int32] unique {
    group g1
    tier cold after 1d
    1 v: string(4)
  }
}
";
    let w = oliviadb_schema::lint::warnings(&load(src).unwrap());
    for needle in
        ["residency eu is recorded", "placement has no effect", "partition by range has no effect", "tier cold after 1d is recorded", "group g1 has no effect"]
    {
        assert!(w.iter().any(|m| m.contains(needle)), "{needle}: {w:?}");
    }
}

/// A service profile with no `txn scope` line whose direct writes reach several aggregates is
/// `cross` (issue 264); `txn scope aggregate` keeps it to one; one aggregate, an agent and a
/// `propose` grant are not inferred. The formatter writes the scope that applies, so a formatted
/// schema says it.
#[test]
fn txn_scope_cross_is_inferred_from_the_grants() {
    let head = "schema s version 1
aggregate A {
  key k: string(3)
  1 f: string(2)
}
aggregate B {
  key k: string(3)
  1 f: string(2)
}
";
    let two = "  update A/{k} fields(f)\n  update B/{k} fields(f)\n";
    let scope = |body: &str, kind: &str| {
        let sc = load(&format!("{head}profile p for {kind} \"p\" {{\n{body}}}\n")).unwrap_or_else(|e| panic!("{}", oliviadb_schema::report("t", &e)));
        (sc.profiles[0].cross_aggregate, sc.profiles[0].txn_inferred)
    };
    assert_eq!(scope(two, "service"), (true, true));
    assert_eq!(scope(&format!("  txn scope aggregate\n{two}"), "service"), (false, false));
    assert_eq!(scope(&format!("  txn scope cross\n{two}"), "service"), (true, false));
    assert_eq!(scope("  update A/{k} fields(f)\n  get B/{k}\n", "service"), (false, false));
    assert_eq!(scope("  get A/{k}\n  get B/{k}\n", "service"), (false, false));
    let sc = load(&format!("{head}profile p for service \"p\" {{\n{two}}}\n")).unwrap();
    assert!(fmt::format(&sc).contains("  txn scope cross\n"));
}

/// OliviaDB/oliviadb#258: what the server cannot serve natively is refused by the check, not
/// found out as a 501 at run time. A reference from a native aggregate into an aggregate that is
/// not served natively (typed keys are native; format 1 keys are the DL/I format) makes every
/// request of the first one answer 501 ("refers to B, which is not served natively").
#[test]
fn a_native_aggregate_may_not_refer_into_one_that_is_not_served_natively() {
    let src = "schema s version 1
aggregate D root R {
  key k: bytes(4) format 1
  1 f: string(3)
}
aggregate A {
  key id: string(4)
  1 d: ref D
}
";
    let e: Vec<String> = oliviadb_schema::load_new(src, &Default::default()).expect_err("refused").iter().map(|d| d.to_string()).collect();
    assert!(e.iter().any(|m| m.starts_with("8:") && m.contains("A.d") && m.contains("not served natively") && m.contains('D')), "{e:?}");
    // A server still loads it, as releases before 0.7.0 served it.
    assert!(load(src).is_ok());
    // A reference between native aggregates still passes.
    let ok = "schema s version 1
aggregate B {
  key id: string(4)
}
aggregate A {
  key id: string(4)
  1 b: ref B
}
";
    assert!(load(ok).is_ok());
}

/// OliviaDB/oliviadb#258: a `history` that is shorter than another aggregate's is not kept: the
/// server keeps the longest history of the aggregates it serves for every aggregate, and at
/// least a day (docs/schema-language.md, "Data protection, history and storage"). The schema
/// works, so it passes with a warning that names both.
#[test]
fn a_shorter_history_than_another_aggregates_is_warned_of() {
    let src = "schema s version 1
aggregate A {
  key id: string(4)
  history 30d
}
aggregate B {
  key id: string(4)
  history 1d
}
aggregate C {
  key id: string(4)
  history 12h
}
";
    let w = oliviadb_schema::lint::warnings(&load(src).unwrap());
    assert!(w.iter().any(|m| m.starts_with("B: history 1d") && m.contains("30d") && m.contains('A')), "{w:?}");
    assert!(w.iter().any(|m| m.starts_with("C: history 12h") && m.contains("at least a day")), "{w:?}");
    assert!(!w.iter().any(|m| m.starts_with("A: history")), "the longest is kept as written: {w:?}");
}

/// OliviaDB/oliviadb#258: a grant that scans without saying `scan` fails `profile check`; the
/// same grants are listed by `check::deploy_problems`, which `schema check` refuses, so that a
/// schema that fails the profile check does not pass the schema check.
#[test]
fn grants_that_scan_without_declaring_it_are_deploy_problems() {
    let src = "schema s version 1
aggregate A {
  key id: string(4)
  child C [n: int32] unique {
    1 v: string(4)
  }
}
profile p for service \"p\" {
  range A/{id}/C by v limit 10
}
";
    let sc = load(src).unwrap();
    let r = oliviadb_schema::check::deploy_problems(&sc);
    assert_eq!(r.len(), 1);
    assert!(r[0].msg.contains("profile p") && r[0].msg.contains("range A/{id}/C by v") && r[0].msg.contains("neither the first key part"), "{}", r[0].msg);
    // With `scan` declared, or by a key part, the grant is served as written.
    let with_scan = src.replace("limit 10", "limit 10 scan");
    assert!(oliviadb_schema::check::deploy_problems(&load(&with_scan).unwrap()).is_empty());
    let by_key = src.replace("by v", "by n");
    assert!(oliviadb_schema::check::deploy_problems(&load(&by_key).unwrap()).is_empty());
}

// OliviaDB/oliviadb#442 and spec/schema.md 4.12: `expires at F` and `expires D after F`.
#[test]
fn expiry_parses_formats_and_round_trips() {
    let src = "schema s version 1
aggregate Session {
  key id: string(20)
  1 valid_until: timestamp optional
  expires at valid_until
  child Code [n: int32] unique {
    1 created: timestamp auto commit_time
    expires 90d after created
  }
}
";
    let sc = load(src).unwrap();
    let e = sc.aggregates[0].root.expires.clone().unwrap();
    assert_eq!((e.field.as_str(), e.after.as_deref()), ("valid_until", None));
    let e = sc.aggregates[0].root.children[0].expires.clone().unwrap();
    assert_eq!((e.field.as_str(), e.after.as_deref()), ("created", Some("90d")));
    let text = fmt::format(&sc);
    assert!(text.contains("expires at valid_until") && text.contains("expires 90d after created"), "{text}");
    assert_eq!(load(&text).unwrap(), sc);
    let j = canon::canonical(&sc);
    assert!(j.contains(r#""expires":{"field":"valid_until"}"#) && j.contains(r#""expires":{"after":"90d","field":"created"}"#), "{j}");
    assert_eq!(canon::parse_json(&j).unwrap(), sc);
}

#[test]
fn expiry_declarations_that_cannot_work_are_refused() {
    let head = "schema s version 1\n";
    let e = errs(&format!("{head}aggregate A {{\n key k: string(4)\n 1 n: string(4)\n expires at n\n}}\n"));
    assert!(e.iter().any(|m| m.contains("expires needs a timestamp field")), "{e:?}");
    let e = errs(&format!("{head}aggregate A {{\n key k: string(4)\n expires at nope\n}}\n"));
    assert!(e.iter().any(|m| m.contains("expires names nope")), "{e:?}");
    let e = errs(&format!("{head}aggregate A {{\n key k: string(4)\n 1 t: timestamp\n expires 0s after t\n}}\n"));
    assert!(e.iter().any(|m| m.contains("not a duration above zero")), "{e:?}");
    let e = errs(&format!("{head}aggregate A {{\n key k: string(4)\n 1 t: timestamp\n expires at t\n expires at t\n}}\n"));
    assert!(e.iter().any(|m| m.contains("a second expires")), "{e:?}");
    // A restrict reference to a type that expires could never let it go.
    let e = errs(&format!(
        "{head}aggregate A {{\n key k: string(4)\n 1 t: timestamp\n expires at t\n}}\naggregate B {{\n key k: string(4)\n 1 a: ref A on delete restrict\n}}\n"
    ));
    assert!(e.iter().any(|m| m.contains("on delete restrict refers to A, which expires")), "{e:?}");
    // Cascade and keep are fine.
    assert!(load(&format!("{head}aggregate A {{\n key k: string(4)\n 1 t: timestamp\n expires at t\n}}\naggregate B {{\n key k: string(4)\n 1 a: ref A on delete cascade\n}}\n")).is_ok());
}

// OliviaDB/oliviadb#463: a child that other aggregates refer to may be an aggregate of its own.
const PARTS: &str = "schema s version 1
aggregate Project {
  key id: string(8)
  1 name: string(40)
  child Part [no: string(8)] unique {
    1 title: string(40)
    OWNED
  }
}
aggregate Order {
  key id: string(8)
  1 part: ref Project/Part on delete keep
}
";

#[test]
fn a_child_that_other_aggregates_refer_to_gets_a_hint() {
    let w = oliviadb_schema::lint::warnings(&load(&PARTS.replace("OWNED", "")).unwrap());
    let hit: Vec<&String> = w.iter().filter(|m| m.contains("may be") || m.contains("aggregate of its own")).collect();
    assert_eq!(hit.len(), 1, "{w:?}");
    assert!(hit[0].starts_with("Project/Part: Order.part refer to this child type"), "{}", hit[0]);
    assert!(hit[0].contains("docs/design-pitfalls.md"), "{}", hit[0]);
}

#[test]
fn the_hint_is_silenced_for_one_type_with_a_reason() {
    let sc = load(&PARTS.replace("OWNED", "owned \"parts are never shared between projects\"")).unwrap();
    assert!(!oliviadb_schema::lint::warnings(&sc).iter().any(|m| m.contains("aggregate of its own")));
    assert_eq!(sc.aggregates[0].root.children[0].owned.as_deref(), Some("parts are never shared between projects"));
    let text = fmt::format(&sc);
    assert!(text.contains("owned \"parts are never shared between projects\""), "{text}");
    assert_eq!(load(&text).unwrap(), sc);
    assert_eq!(canon::parse_json(&canon::canonical(&sc)).unwrap(), sc);
    let e = errs(&PARTS.replace("OWNED", "owned \"\""));
    assert!(e.iter().any(|m| m.contains("owned needs a reason")), "{e:?}");
}

/// No warning on the schemas the specification and the documentation show: references inside one
/// aggregate (siblings, the root) and to roots are normal.
#[test]
fn the_hint_is_silent_on_the_example_schemas() {
    for dir in ["/../../../spec/schema/examples", "/../../../docs/schema-examples"] {
        let Ok(rd) = std::fs::read_dir(format!("{}{dir}", env!("CARGO_MANIFEST_DIR"))) else { continue };
        for e in rd.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "olv")) {
            let sc = load(&std::fs::read_to_string(e.path()).unwrap()).unwrap();
            let w = oliviadb_schema::lint::warnings(&sc);
            assert!(!w.iter().any(|m| m.contains("aggregate of its own")), "{}: {w:?}", e.path().display());
        }
    }
}

// OliviaDB/oliviadb#462, spec/schema.md 4.14: `acyclic` on a ref field to its own type.
#[test]
fn acyclic_round_trips_and_is_refused_where_it_cannot_mean_anything() {
    let ok = "schema s version 1
aggregate Item {
  key id: string(8)
  1 part: ref Item on delete keep optional acyclic
}
";
    let sc = load(ok).unwrap();
    assert!(sc.aggregates[0].root.fields[0].acyclic);
    let text = fmt::format(&sc);
    assert!(text.contains("optional acyclic"), "{text}");
    assert_eq!(load(&text).unwrap(), sc);
    assert_eq!(canon::parse_json(&canon::canonical(&sc)).unwrap(), sc);
    let other = "schema s version 1
aggregate Item {
  key id: string(8)
  1 owner: ref Owner acyclic
}
aggregate Owner {
  key id: string(8)
}
";
    assert!(errs(other).iter().any(|m| m.contains("acyclic is for a ref field that leads to its own type")), "{:?}", errs(other));
    let plain = "schema s version 1
aggregate Item {
  key id: string(8)
  1 n: int32 acyclic
}
";
    assert!(errs(plain).iter().any(|m| m.contains("acyclic is for a ref field")), "{:?}", errs(plain));
}
