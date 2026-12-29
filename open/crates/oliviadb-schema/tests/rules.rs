// SPDX-License-Identifier: Apache-2.0
//! `check` rules (OliviaDB/oliviadb#450, spec/schema.md 4.13): the grammar, the types, and the
//! three-valued logic. The expected values are PostgreSQL 16's: "a check constraint is satisfied if
//! the check expression evaluates to true or the null value" (5.5.1 Check Constraints), the truth
//! tables of 9.1 (Logical Operators), "Ordinary comparison operators yield null ... when either
//! input is null" and `IS NULL` (9.2).

use oliviadb_core::json::Json;
use oliviadb_schema::{fmt, load, rule};

const SRC: &str = "schema s version 1
aggregate Acct {
  key no: string(8)
  1 balance: decimal(9,2)
  2 overdraft: decimal(9,2) optional
  3 status: enum { open = \"O\", closed = \"C\" }
  4 opened: date optional
  5 owner: ref Cust
  6 payer: ref Cust/Card optional
  7 flag: bool optional
  RULES
}
aggregate Cust {
  key id: string(8)
  child Card [n: string(4)] unique { 1 x: int16 }
}
";

fn node(rules: &str) -> Result<oliviadb_schema::ir::Schema, Vec<String>> {
    load(&SRC.replace("RULES", rules)).map_err(|e| e.iter().map(|d| d.to_string()).collect())
}

/// Evaluate `expr` for these fields: Some(true), Some(false) or None (unknown).
fn run(expr: &str, fields: &[(&str, Json)]) -> Option<bool> {
    let sc = node(&format!("check r: {expr}")).unwrap_or_else(|e| panic!("{expr}: {e:?}"));
    let n = &sc.aggregates[0].root;
    let e = rule::parse_text(&n.checks[0].expr).unwrap();
    let scope = rule::Scope::of(n);
    let key = Json::Str("A1".into());
    rule::eval(&e, &scope, &|name| match name {
        "no" => Some(key.clone()),
        _ => fields.iter().find(|(k, _)| *k == name).map(|(_, v)| v.clone()),
    })
    .unwrap()
}

fn d(s: &str) -> Json {
    Json::Str(s.into())
}

#[test]
fn a_rule_parses_prints_and_round_trips() {
    let sc = node("check funds: balance >= -overdraft\n  check pair: part(payer, 1) = owner implies status = open").unwrap();
    let n = &sc.aggregates[0].root;
    assert_eq!(n.checks.len(), 2);
    assert_eq!(n.checks[0].name, "funds");
    let text = fmt::format(&sc);
    assert!(text.contains("check funds: balance >= -overdraft"), "{text}");
    assert!(text.contains("check pair: (part(payer, 1) = owner) implies (status = open)"), "{text}");
    assert_eq!(load(&text).unwrap(), sc);
    let j = oliviadb_schema::canon::canonical(&sc);
    assert_eq!(oliviadb_schema::canon::parse_json(&j).unwrap(), sc);
    assert_eq!(fmt::format(&load(&text).unwrap()), text);
}

#[test]
fn null_makes_a_comparison_unknown_and_unknown_passes() {
    // A balance of -5 against an overdraft that is not there: the comparison is unknown.
    assert_eq!(run("balance >= -overdraft", &[("balance", d("-5.00"))]), None);
    assert_eq!(run("balance >= -overdraft", &[("balance", d("-5.00")), ("overdraft", d("10.00"))]), Some(true));
    assert_eq!(run("balance >= -overdraft", &[("balance", d("-15.00")), ("overdraft", d("10.00"))]), Some(false));
    assert_eq!(run("balance >= -coalesce(overdraft, 0)", &[("balance", d("-5.00"))]), Some(false));
    assert_eq!(run("overdraft is null", &[]), Some(true));
    assert_eq!(run("overdraft is not null", &[("overdraft", d("1"))]), Some(true));
}

#[test]
fn and_or_not_follow_the_three_valued_tables() {
    // flag is null: unknown. The cases of PostgreSQL 9.1's tables.
    let u = "flag";
    let cases: [(&str, Option<bool>); 8] = [
        ("true and flag", None),
        ("false and flag", Some(false)),
        ("true or flag", Some(true)),
        ("false or flag", None),
        ("not flag", None),
        ("flag and flag", None),
        ("flag implies true", Some(true)),
        ("flag implies false", None),
    ];
    for (e, want) in cases {
        assert_eq!(run(e, &[]), want, "{e} with {u} null");
    }
    assert_eq!(run("false implies false", &[]), Some(true));
    assert_eq!(run("true implies false", &[]), Some(false));
}

#[test]
fn arithmetic_enums_dates_and_reference_parts() {
    assert_eq!(run("balance * 2 - 1 = 9", &[("balance", d("5.00"))]), Some(true));
    assert_eq!(run("status = open", &[("status", d("open"))]), Some(true));
    assert_eq!(run("status != closed", &[("status", d("open"))]), Some(true));
    assert_eq!(run("opened < \"2026-01-01\"", &[("opened", d("2025-12-31"))]), Some(true));
    assert_eq!(run("part(payer, 1) = owner", &[("owner", d("C1")), ("payer", d("C1/K1"))]), Some(true));
    assert_eq!(run("part(payer, 1) = owner", &[("owner", d("C2")), ("payer", d("C1/K1"))]), Some(false));
    assert_eq!(run("part(payer, 1) = owner", &[("owner", d("C2"))]), None);
    assert_eq!(run("no = \"A1\"", &[]), Some(true));
}

#[test]
fn rules_that_cannot_hold_are_refused_with_the_rule_named() {
    let e = |r: &str| node(r).unwrap_err().join("\n");
    assert!(e("check r: nope > 1").contains("check r: no field or key part nope"), "{}", e("check r: nope > 1"));
    assert!(e("check r: balance").contains("check r: the rule must be true or false"), "{}", e("check r: balance"));
    assert!(e("check r: balance = \"x\"").contains("check r: cannot compare"), "{}", e("check r: balance = \"x\""));
    assert!(e("check r: status = shut").contains("shut is no member"), "{}", e("check r: status = shut"));
    assert!(e("check r: part(payer, 3) = owner").contains("part: payer has 2 levels"), "{}", e("check r: part(payer, 3) = owner"));
    assert!(e("check r: balance > 0\n check r: balance < 9").contains("check r twice"), "{}", e("check r: balance > 0\n check r: balance < 9"));
    assert!(e("check r: balance >").contains("expected"), "{}", e("check r: balance >"));
    assert!(e("check r: opened < \"not a date\"").contains("not a date"), "{}", e("check r: opened < \"not a date\""));
}

/// spec/schema.md 4.13, "Size": a long or deep rule is refused, not parsed by a recursion that
/// ends the process.
#[test]
fn a_rule_has_a_size() {
    for expr in [
        format!("{}flag{}", "(".repeat(200_000), ")".repeat(200_000)),
        format!("{}balance > 0", "- ".repeat(200_000)),
        format!("flag{}", " or flag".repeat(200_000)),
        format!("flag{}", " or flag".repeat(65)),
        format!("{}flag", "not ".repeat(65)),
    ] {
        let e = node(&format!("check r: {expr}")).expect_err("refused");
        assert!(e.iter().any(|m| m.contains("4000 words") || m.contains("64 levels")), "{e:?}");
        // The message says what to do.
        assert!(e.iter().any(|m| m.contains("split it into several rules, which are all checked")), "{e:?}");
    }
    // What the message advises: the same chain in groups is not as deep.
    let grouped = format!("({}) or ({})", vec!["flag"; 40].join(" or "), vec!["flag"; 40].join(" or "));
    assert_eq!(run(&grouped, &[("flag", Json::Bool(true))]), Some(true));
    // At the limit: read, kept as its canonical text, read again and evaluated.
    for expr in [format!("{}flag{}", "(".repeat(60), ")".repeat(60)), format!("flag{}", " or flag".repeat(64)), format!("{}flag", "not ".repeat(64))] {
        assert_eq!(run(&expr, &[("flag", Json::Bool(true))]), Some(true), "{expr}");
    }
}
