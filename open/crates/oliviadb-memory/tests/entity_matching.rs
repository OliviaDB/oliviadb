// SPDX-License-Identifier: Apache-2.0
//! Write-time entity matching (OliviaDB/oliviadb#424, docs/guide-agent-memory.md "How
//! deduplication works"). The expected decisions follow from the rules the guide states (a
//! nickname, an initial, a title, "Family, Given", a swapped pair of letters and a company
//! form are the same entity; a generational suffix, another given name, another company word
//! are not; two entities of one name are told apart by a qualifier in the text or an identity
//! attribute), not from an earlier run of the code.

use oliviadb_memory::*;

fn mem(tag: &str, threshold: Option<f32>) -> (Memory, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("oliviadb-entity-matching-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    (open(&dir, threshold), dir)
}

fn open(dir: &std::path::Path, threshold: Option<f32>) -> Memory {
    let mut c = Config::new(dir, oliviadb_testkit::key("entity-matching"));
    if let Some(t) = threshold {
        c.match_threshold = t;
    }
    Memory::open(c).unwrap()
}

static STEP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn say(m: &Memory, text: &str, entity: &str, attr: &str, value: &str) -> String {
    let n = STEP.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let r = m
        .remember(&Remember {
            tenant: "t".into(),
            principal: "p".into(),
            thread: "main".into(),
            step_id: format!("s{n}"),
            text: text.into(),
            at_ms: Some(1_700_000_000_000 + n * 1000),
            entities: vec![],
            claims: vec![ClaimIn { entity: entity.into(), attr: attr.into(), value: value.into(), valid_from: None, inferred: false }],
            durability: Durability::Session,
            visibility: Visibility::Tenant,
        })
        .unwrap();
    match &r.decisions[0] {
        Decision::New(_) => "New".into(),
        Decision::Reinforce(_) => "Reinforce".into(),
        Decision::Supersede { .. } => "Supersede".into(),
        Decision::Dispute { .. } => "Dispute".into(),
        Decision::Rejected(w) => format!("Rejected: {w}"),
    }
}

fn lives(m: &Memory, who: &str, city: &str) -> String {
    say(m, &format!("{who} lives in {city}."), who, "location", city)
}

#[test]
fn other_forms_of_a_name_are_the_same_entity() {
    let (m, d) = mem("forms", None);
    assert_eq!(lives(&m, "Robert Weber", "Oslo"), "New");
    for form in ["Bob Weber", "Dr. Robert Weber", "Weber, Robert", "R. Weber", "Robert Wrber", "Róbert Weber"] {
        // Each one is a name of the entity of the first call: the same fact is reinforced.
        let want = if form == "Robert Wrber" { "New" } else { "Reinforce" };
        assert_eq!(lives(&m, form, "Oslo"), want, "{form}");
    }
    // "Wrber" is a one-letter deletion, not a swap: another entity (OliviaDB/oliviadb#424: only swaps).
    assert_eq!(lives(&m, "Robert Webre", "Oslo"), "Reinforce", "two letters swapped");
    // A company form.
    assert_eq!(lives(&m, "Acme Corp", "Turin"), "New");
    assert_eq!(lives(&m, "Acme, Inc.", "Turin"), "Reinforce");
    // The new forms are names of the entity for later reads as well.
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn different_people_stay_apart() {
    let (m, d) = mem("apart", None);
    assert_eq!(lives(&m, "John Smith Sr.", "Oslo"), "New");
    assert_eq!(lives(&m, "John Smith Jr.", "Oslo"), "New", "a generational suffix is part of the name");
    assert_eq!(lives(&m, "Mario Rossi", "Turin"), "New");
    assert_eq!(lives(&m, "Maria Rossi", "Turin"), "New", "names one letter apart");
    assert_eq!(lives(&m, "Acme Corp", "Turin"), "New");
    assert_eq!(lives(&m, "Acme Labs", "Turin"), "New");
    // Two candidates for an initial: no merge.
    assert_eq!(lives(&m, "Anna Keller", "Graz"), "New");
    assert_eq!(lives(&m, "Alma Keller", "Graz"), "New");
    assert_eq!(lives(&m, "A. Keller", "Graz"), "New", "ambiguous: two entities match");
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn the_threshold_is_the_setting() {
    // 1.0 is the matching of 0.5: only case, spacing and punctuation are folded.
    let (m, d) = mem("off", Some(1.0));
    assert_eq!(lives(&m, "Robert Weber", "Oslo"), "New");
    assert_eq!(lives(&m, "Bob Weber", "Oslo"), "New");
    assert_eq!(lives(&m, "robert  weber.", "Oslo"), "Reinforce");
    let _ = std::fs::remove_dir_all(d);
    // 0.96: the rules scored 0.95 and below do not apply, those at 0.98 still do.
    let (m, d) = mem("mid", Some(0.96));
    assert_eq!(lives(&m, "Robert Weber", "Oslo"), "New");
    assert_eq!(lives(&m, "Bob Weber", "Oslo"), "New");
    assert_eq!(lives(&m, "Weber, Robert", "Oslo"), "Reinforce");
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn one_name_two_people() {
    let (m, d) = mem("same-name", None);
    // The qualifier after the name tells two Ada Foxes apart; the second one is a new entity,
    // not a move of the first.
    assert_eq!(say(&m, "Ada Fox (the engineer) lives in Oslo.", "Ada Fox", "location", "Oslo"), "New");
    assert_eq!(say(&m, "Ada Fox (the pianist, not the engineer) lives in Rome.", "Ada Fox", "location", "Rome"), "New");
    // Each is found again by its qualifier.
    assert_eq!(say(&m, "Ada Fox (the pianist) lives in Rome.", "Ada Fox", "location", "Rome"), "Reinforce");
    assert_eq!(say(&m, "Ada Fox (the engineer) lives in Oslo.", "Ada Fox", "location", "Oslo"), "Reinforce");
    // Without a qualifier it is a move of the first Ada Fox, as before.
    assert_eq!(say(&m, "Ada Fox lives in Bonn.", "Ada Fox", "location", "Bonn"), "Supersede");
    // An identity attribute that differs is another person too.
    assert_eq!(say(&m, "Eli Roth has the date of birth 1980-02-03.", "Eli Roth", "date_of_birth", "1980-02-03"), "New");
    assert_eq!(say(&m, "Eli Roth has the date of birth 1991-07-09.", "Eli Roth", "date_of_birth", "1991-07-09"), "New");
    assert_eq!(say(&m, "Eli Roth has the date of birth 1980-02-03.", "Eli Roth", "date_of_birth", "1980-02-03"), "Reinforce");
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn merged_names_survive_a_reopen() {
    let (m, d) = mem("reopen", None);
    assert_eq!(lives(&m, "Robert Weber", "Oslo"), "New");
    assert_eq!(lives(&m, "Bob Weber", "Oslo"), "Reinforce");
    assert_eq!(say(&m, "Ada Fox (the engineer) lives in Oslo.", "Ada Fox", "location", "Oslo"), "New");
    assert_eq!(say(&m, "Ada Fox (the pianist) lives in Rome.", "Ada Fox", "location", "Rome"), "New");
    drop(m);
    let m = open(&d, None);
    assert_eq!(lives(&m, "Bob Weber", "Oslo"), "Reinforce");
    assert_eq!(lives(&m, "Rob Weber", "Oslo"), "Reinforce");
    assert_eq!(say(&m, "Ada Fox (the pianist) lives in Rome.", "Ada Fox", "location", "Rome"), "Reinforce");
    assert_eq!(say(&m, "Ada Fox (the engineer, not the pianist) lives in Oslo.", "Ada Fox", "location", "Oslo"), "Reinforce");
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn attribute_aliases_are_a_setting() {
    // `employed_by` is in no built-in table: a second attribute, as in 0.5.
    let (m, d) = mem("attr-off", None);
    assert_eq!(say(&m, "Ida Moe works at Acme.", "Ida Moe", "employer", "Acme"), "New");
    assert_eq!(say(&m, "Ida Moe works at Acme.", "Ida Moe", "employed_by", "Acme"), "New");
    let _ = std::fs::remove_dir_all(d);
    // With the alias configured it is the same attribute.
    let dir = std::env::temp_dir().join(format!("oliviadb-entity-matching-attr-on-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut c = Config::new(&dir, oliviadb_testkit::key("entity-matching"));
    c.attribute_aliases = vec![("Employed By".into(), "employer".into()), ("works_for".into(), "employer".into())];
    let m = Memory::open(c).unwrap();
    assert_eq!(say(&m, "Ida Moe works at Acme.", "Ida Moe", "employer", "Acme"), "New");
    assert_eq!(say(&m, "Ida Moe works at Acme.", "Ida Moe", "employed_by", "Acme"), "Reinforce");
    assert_eq!(say(&m, "Ida Moe works at Acme.", "Ida Moe", "works_for", "Acme"), "Reinforce");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn add_alias_joins_names_the_rules_cannot() {
    let (m, d) = mem("alias", None);
    assert_eq!(lives(&m, "Katarzyna Nowak", "Gdansk"), "New");
    assert_eq!(lives(&m, "Kasia Nowak", "Gdansk"), "New", "a nickname the table does not know");
    // Kasia Nowak is now an entity of its own; a name that names another entity is refused.
    assert!(matches!(m.add_alias("t", "Katarzyna Nowak", "Kasia Nowak"), Err(MemError::Invalid(_))));
    m.add_alias("t", "Katarzyna Nowak", "K. Nowakova").unwrap();
    assert_eq!(lives(&m, "K. Nowakova", "Gdansk"), "Reinforce");
    let _ = std::fs::remove_dir_all(d);
}
