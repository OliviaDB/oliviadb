// SPDX-License-Identifier: Apache-2.0
//! Agent policies: row predicates with user attributes, attribute visibility, value
//! masks, the masked personal-data class, derived data and search that leak nothing.

use oliviadb_memory::text::TextMasker;
use oliviadb_memory::*;
use std::collections::HashMap;
use std::sync::Arc;

/// Test masker: e-mail addresses and words of a fixed name list.
struct Masker;

impl TextMasker for Masker {
    fn spans(&self, text: &str) -> Vec<(usize, usize, String)> {
        let mut out = vec![];
        let mut at = 0;
        for w in text.split(' ') {
            let t = w.trim_end_matches(['.', ',', ';']);
            if t.contains('@') {
                out.push((at, at + t.len(), "EMAIL".into()));
            } else if ["Alice", "Bruno"].contains(&t) {
                out.push((at, at + t.len(), "PERSON".into()));
            }
            at += w.len() + 1;
        }
        out
    }
}

fn rem(step: &str, text: &str, ents: &[&str], claims: &[(&str, &str, &str)]) -> Remember {
    Remember {
        tenant: "bank".into(),
        principal: "kyc".into(),
        thread: "t".into(),
        step_id: step.into(),
        text: text.into(),
        at_ms: None,
        entities: ents.iter().map(|s| s.to_string()).collect(),
        claims: claims
            .iter()
            .map(|(e, a, v)| ClaimIn { entity: e.to_string(), attr: a.to_string(), value: v.to_string(), valid_from: None, inferred: false })
            .collect(),
        durability: Durability::Durable,
        visibility: Visibility::Tenant,
    }
}

fn q(text: &str) -> Recall {
    Recall {
        tenant: "bank".into(),
        principal: "agent".into(),
        teams: vec![],
        thread: None,
        query: text.into(),
        budget: 600,
        min_ts: None,
        known_at: None,
        valid_at: None,
        already: vec![],
        alternatives: false,
    }
}

#[test]
fn policies_filter_and_mask_before_ranking() {
    let d = std::env::temp_dir().join(format!("oliviadb-mem-policy-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut cfg = Config::new(&d, oliviadb_testkit::key("master-6"));
    cfg.masker = Some(Arc::new(Masker));
    let m = Memory::open(cfg).unwrap();
    let r1 = m
        .remember(&rem(
            "1",
            "Alice lives in Paris, passport P123456, e-mail alice@example.com, risk score high.",
            &["Alice"],
            &[("Alice", "location", "Paris"), ("Alice", "passport", "P123456"), ("Alice", "risk", "high")],
        ))
        .unwrap();
    assert_eq!(r1.decisions.len(), 3);
    m.remember(&rem("2", "Bruno lives in Rome, passport R987654.", &["Bruno"], &[("Bruno", "location", "Rome"), ("Bruno", "passport", "R987654")])).unwrap();
    m.set_entity_attrs("bank", "Alice", &[("branch", "A")]).unwrap();
    m.set_entity_attrs("bank", "Bruno", &[("branch", "B")]).unwrap();
    let user: HashMap<String, String> = [("branch".to_string(), "A".to_string())].into();
    // A policy without row predicates must say so explicitly.
    let open = Policy { name: "x".into(), predicates: vec![], all_entities: false, attributes: None, masks: vec![], mask_personal_data: false };
    assert!(matches!(m.recall_as(&q("x"), &open, &user), Err(MemError::Invalid(_))));
    // Row predicate with the user's branch: Bruno is invisible, even by exact value.
    let branch = Policy {
        name: "branch".into(),
        predicates: vec![Predicate { attr: "branch".into(), op: Op::Eq, values: vec!["$user.branch".into()] }],
        all_entities: false,
        attributes: None,
        masks: vec![],
        mask_personal_data: false,
    };
    let t = m.recall_as(&q("who has passport R987654 Rome Bruno"), &branch, &user).unwrap().text;
    assert!(!t.contains("Bruno") && !t.contains("R987654") && !t.contains("Rome"), "{t}");
    // Attribute visibility and masks: passport hidden from search by value, risk partly shown.
    let pol = Policy { attributes: Some(vec!["location".into(), "risk".into()]), masks: vec![("risk".into(), MaskHow::Partial(2))], ..branch.clone() };
    let p = m.recall_as(&q("passport P123456"), &pol, &user).unwrap();
    // Facts with the hidden attribute never appear (free text is the masked class's job).
    assert!(p.items.iter().filter(|i| i.kind != "episode").all(|i| !i.text.contains("P123456")), "{}", p.text);
    let p = m.recall_as(&q("Alice location risk passport"), &pol, &user).unwrap();
    let facts: Vec<&PackItem> = p.items.iter().filter(|i| i.kind != "episode").collect();
    assert!(facts.iter().all(|i| !i.text.contains("passport")), "{:#?}", facts);
    assert!(p.text.contains("risk: **gh") && p.text.contains("location: Paris"), "{}", p.text);
    // The masked class: personal data masked in text and in derived digests, and a query
    // by the masked value finds nothing through the masked index.
    let pii = Policy { mask_personal_data: true, ..branch.clone() };
    let p = m.recall_as(&q("alice@example.com"), &pii, &user).unwrap();
    assert!(!p.text.contains("alice@example.com"), "{}", p.text);
    let p = m.recall_as(&q("Paris passport risk e-mail"), &pii, &user).unwrap();
    assert!(!p.text.contains("Alice") && !p.text.contains("alice@") && p.text.contains("[EMAIL]"), "{}", p.text);
    // Navigation applies the same policy: hidden attribute absent, masked value masked,
    // the other branch's entity invisible, detected people outside it masked.
    let v = Viewer { tenant: "bank".into(), principal: "agent".into(), teams: vec![] };
    let facts = m.entity_facts_as(&v, "Alice", None, false, &pol, &user).unwrap();
    assert!(facts.iter().all(|f| f.attr != "passport") && facts.iter().any(|f| f.attr == "risk" && f.value == "**gh"), "{facts:?}");
    assert!(m.entity_facts_as(&v, "Bruno", None, false, &pol, &user).unwrap().is_empty());
    assert_eq!(m.entity_names_as(&v, &pol, &user).unwrap(), vec!["Alice".to_string()]);
    let eps = m.episodes_as(&v, "kyc", None, &pii, &user).unwrap();
    assert!(eps.len() == 1 && !eps[0].text.contains("alice@example.com"), "{eps:?}");
    // Fail closed: masking personal data without a masker is refused.
    let m2 = Memory::open(Config::new(d.join("plain"), oliviadb_testkit::key("master-7"))).unwrap();
    assert!(matches!(m2.recall_as(&q("x"), &pii, &user), Err(MemError::Invalid(_))));
    let _ = std::fs::remove_dir_all(&d);
}

/// `PartialFixed(n)` shows the last n characters after `***`, whatever the value's length
/// (issue 24); `Partial(n)` shows one `*` for each hidden character. A value of n characters
/// or fewer is shown whole in both.
#[test]
fn a_fixed_partial_mask_does_not_show_the_length() {
    use oliviadb_memory::policy::mask_value;
    let key = [7u8; 32];
    assert_eq!(mask_value(&MaskHow::Partial(4), "Ada Lovelace", &key), "********lace");
    assert_eq!(mask_value(&MaskHow::PartialFixed(4), "Ada Lovelace", &key), "***lace");
    assert_eq!(mask_value(&MaskHow::PartialFixed(4), "Alan Mathison Turing", &key), "***ring");
    assert_eq!(mask_value(&MaskHow::PartialFixed(2), "Zoë Ångström", &key), "***öm", "characters, not bytes");
    assert_eq!(mask_value(&MaskHow::PartialFixed(4), "abc", &key), "***abc");
}

/// NE holds only for a value that can be compared: not for a missing attribute, not for a
/// `$user` attribute the user does not have, not for bytes that are no value of the field.
#[test]
fn ne_needs_a_value_and_something_to_compare_it_with() {
    let p = |v: &str| Policy {
        predicates: vec![Predicate { attr: "branch".into(), op: Op::Ne, values: vec![v.into()] }],
        all_entities: false,
        ..Policy::allow_all()
    };
    let user = std::collections::HashMap::new();
    let have = |v: &str| vec![("branch".to_string(), v.to_string())];
    assert!(p("N").admits(&have("S"), &user));
    assert!(!p("N").admits(&have("N"), &user));
    assert!(!p("N").admits(&[], &user));
    assert!(!p("$user.branch").admits(&have("S"), &user));
    assert!(!p("N").admits(&have("x:00000000"), &user));
}
