// SPDX-License-Identifier: Apache-2.0
//! A `check` rule over a masked field and a field the same profile may update gives the masked value away by
//! trial, and `schema check` warns.

fn warned(mask: &str, update: &str) -> bool {
    let s = format!(
        "schema s version 1\naggregate A {{\n  key id: string(4)\n  1 secret_limit: int32\n  2 amount: int32\n  3 note: string(8) optional\n  check within: amount <= secret_limit\n}}\nprofile app for service \"svc\" {{\n  {mask}\n  get A/{{id}}\n  {update}\n}}\n"
    );
    let w = oliviadb_schema::lint::warnings(&oliviadb_schema::load(&s).unwrap());
    w.iter().any(|x| x.contains("check within") && x.contains("secret_limit"))
}

#[test]
fn a_rule_over_a_masked_and_an_updatable_field_is_warned_of() {
    assert!(warned("mask A.secret_limit redact", "update A/{id}"));
    assert!(warned("mask A.secret_limit redact", "update A/{id} fields(amount)"));
    // Nothing to try with, or nothing hidden.
    assert!(!warned("mask A.secret_limit redact", "update A/{id} fields(note)"));
    assert!(!warned("mask A.secret_limit redact", ""));
    assert!(!warned("", "update A/{id}"));
}
