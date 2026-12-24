// SPDX-License-Identifier: Apache-2.0
//! A refusal does not name a record to a caller who may not see the field that links the
//! record to the request: the name would tell the field's value (spec/schema.md 6). A caller
//! who sees the field in clear is told the name. The expected texts follow from the profiles.

mod common;

use common::T;
use oliviadb_server::Problem;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema bank version 1
aggregate Cust { key id: string(24) 1 name: string(20)
  child Acc [no: string(16)] unique { 1 t: string(8) 2 iban: string(20) } }
aggregate Old { key id: string(24) 1 name: string(8) }
aggregate Res { key id: string(24) 1 cust: ref Old on delete restrict optional }
aggregate Lim { key id: string(24) 1 o: ref Cust on delete cascade }
index by_iban on Cust/Acc(iban) unique
profile admin for service "svc" { insert Cust insert Cust/{x}/Acc insert Old insert Res insert Lim }
profile fld for service "fld" {
  txn scope cross
  get Cust/** except Cust/Acc.iban
  insert Cust/{x}/Acc
  delete Cust/{x}
  delete Cust/{x}/Acc/{a}
  insert Cust
  get Res/{x} except Res.cust
  get Old/{x}
  delete Old/{x}
  get Lim/{x} except Lim.o
}
profile masked for service "masked" {
  txn scope cross
  mask Cust/Acc.iban redact
  mask Res.cust redact
  mask Lim.o redact
  get Cust/**
  insert Cust/{x}/Acc
  insert Cust
  delete Cust/{x}
  delete Cust/{x}/Acc/{a}
  get Res/{x}
  get Old/{x}
  delete Old/{x}
  get Lim/{x}
}
profile clear for service "clear" {
  txn scope cross
  get Cust/**
  insert Cust/{x}/Acc
  insert Cust
  delete Cust/{x}
  delete Cust/{x}/Acc/{a}
  get Res/{x}
  get Old/{x}
  delete Old/{x}
  get Lim/{x}
}
"#;

fn seeded(name: &str) -> T {
    let t = T::with_schema(name, SCHEMA);
    t.ok("POST", "/v1/aggregates/Cust/C1", json!({"fields": {"name": "x"}}));
    t.ok("POST", "/v1/aggregates/Cust/C2", json!({"fields": {"name": "x"}}));
    t.ok("POST", "/v1/aggregates/Cust/C2/Acc/OWNER", json!({"fields": {"t": "x", "iban": "I9"}}));
    t.ok("POST", "/v1/aggregates/Old/o1", json!({"fields": {"name": "x"}}));
    t.ok("POST", "/v1/aggregates/Res/REFR", json!({"fields": {"cust": "o1"}}));
    t.ok("POST", "/v1/aggregates/Cust/C3", json!({"fields": {"name": "x"}}));
    t.ok("POST", "/v1/aggregates/Lim/LREF", json!({"fields": {"o": "C3"}}));
    t
}

fn refused(t: &mut T, who: &str, op: Value) -> Problem {
    t.caller.identity.principal = who.into();
    t.txn(json!([op])).unwrap_err()
}

/// Each refusal with the name it must show only to who sees the linking field.
fn cases() -> [(Value, &'static str); 4] {
    [
        (json!({"op": "insert", "path": "Cust/C1/Acc/q", "fields": {"t": "x", "iban": "I9"}}), "OWNER"),
        (json!({"op": "delete", "path": "Old/o1"}), "REFR"),
        (json!({"op": "delete", "path": "Cust/C3"}), "LREF"),
        (json!({"op": "move", "path": "Cust/C3", "to": "Cust/C4"}), "LREF"),
    ]
}

#[test]
fn a_record_is_not_named_to_who_may_not_see_the_field_that_links_it() {
    let mut t = seeded("hf-hidden");
    for who in ["fld", "masked"] {
        for (op, name) in cases() {
            let e = refused(&mut t, who, op.clone());
            let all = format!("{} {:?}", e.detail, e.members);
            assert!(!all.contains(name), "{who} {op}: {all}");
        }
    }
}

#[test]
fn a_caller_who_sees_the_field_is_still_told_the_name() {
    let mut t = seeded("hf-clear");
    for (op, name) in cases() {
        let e = refused(&mut t, "clear", op.clone());
        assert!(e.detail.contains(name), "{op}: {}", e.detail);
    }
}
