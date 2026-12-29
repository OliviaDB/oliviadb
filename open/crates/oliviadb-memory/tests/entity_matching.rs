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
            entities: vec![entity.into()],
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
    // Two letters swapped often make another real name (Elisa/Elias): not joined at the default
    // threshold (OliviaDB/oliviadb#601), only when an operator lowers it (below).
    assert_eq!(lives(&m, "Robert Webre", "Oslo"), "New", "two letters swapped");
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

/// OliviaDB/oliviadb#601: names that are transpositions of each other and both real names are
/// two people at the default; a threshold of 0.80 turns the swap rule on; above 1.0 only the
/// exact alias joins.
#[test]
fn swapped_letters_are_two_people_by_default() {
    let (m, d) = mem("swap", None);
    for (a, b) in [("Brian Cole", "Brain Cole"), ("Elisa Moreau", "Elias Moreau"), ("Kristen Lund", "Kirsten Lund"), ("Marie Kelly", "Maire Kelly")] {
        assert_eq!(lives(&m, a, "Oslo"), "New");
        assert_eq!(lives(&m, b, "Rome"), "New", "{a} / {b}");
        assert_eq!(lives(&m, a, "Oslo"), "Reinforce", "{a} keeps her city");
    }
    let _ = std::fs::remove_dir_all(d);
    let (m, d) = mem("swap-on", Some(0.80));
    assert_eq!(lives(&m, "Maria Lopez", "Oslo"), "New");
    assert_eq!(lives(&m, "Maria Lpoez", "Oslo"), "Reinforce");
    let _ = std::fs::remove_dir_all(d);
    let (m, d) = mem("exact", Some(1.5));
    assert_eq!(lives(&m, "Robert Weber", "Oslo"), "New");
    assert_eq!(lives(&m, "Bob Weber", "Oslo"), "New");
    assert_eq!(lives(&m, "robert  weber.", "Oslo"), "Reinforce");
    let _ = std::fs::remove_dir_all(d);
}

fn erase_ok(m: &Memory, name: &str) -> EraseReport {
    m.erase_subject("t", name).unwrap()
}

fn facts_of(m: &Memory, who: &str) -> Vec<(String, String)> {
    let v = Viewer { tenant: "t".into(), principal: "p".into(), teams: vec![] };
    m.entity_facts(&v, who, None, false).unwrap().into_iter().map(|f| (f.attr, f.value)).collect()
}

/// OliviaDB/oliviadb#599: the confirmation of an erasure says what the name stands for, a wrong
/// join is taken back, and matching does not make it again.
#[test]
fn a_wrong_join_is_undone_and_erasure_says_what_it_takes() {
    let (m, d) = mem("undo", None);
    assert_eq!(lives(&m, "John Smyth", "Lyon"), "New");
    assert_eq!(lives(&m, "J. Smyth", "Paris"), "Supersede", "joined by the initial rule");
    assert!(m.subject_scope("t", "John Smyth").unwrap().contains("has 2 names"));
    let scope = m.subject_scope("t", "J. Smyth").unwrap();
    assert!(scope.contains("another name of the entity John Smyth"), "{scope}");
    // The own name cannot be removed; another entity's name is not an alias here.
    assert!(matches!(m.remove_alias("t", "J. Smyth", "John Smyth"), Err(MemError::Invalid(_))));
    assert!(matches!(m.remove_alias("t", "John Smyth", "Nobody Else"), Err(MemError::NotFound(_))));
    m.remove_alias("t", "John Smyth", "J. Smyth").unwrap();
    assert_eq!(m.subject_scope("t", "J. Smyth").unwrap(), "");
    // The name is another entity (it holds the claim written under the join), and stays so after a restart.
    assert_eq!(lives(&m, "J. Smyth", "Paris"), "Reinforce");
    drop(m);
    let m = open(&d, None);
    assert_eq!(lives(&m, "J. Smyth", "Paris"), "Reinforce");
    // The wrong join's claim was moved back (OliviaDB/oliviadb#694): the later write of the name
    // found it, and John's own city is Lyon again.
    assert_eq!(lives(&m, "John Smyth", "Lyon"), "Reinforce");
    // Erasing J. Smyth now leaves John Smyth.
    let rep = erase_ok(&m, "J. Smyth");
    assert_eq!(rep.entities.len(), 1);
    assert_eq!(facts_of(&m, "John Smyth"), vec![("location".to_string(), "Lyon".to_string())]);
    let _ = std::fs::remove_dir_all(d);
}

/// OliviaDB/oliviadb#600: every entity filed under a name is exported and erased, and one is
/// addressed as `Name [value]`.
#[test]
fn every_entity_of_a_name_is_in_export_and_erasure() {
    let (m, d) = mem("two", None);
    assert_eq!(say(&m, "Ada Foxe was born on 1980-01-01.", "Ada Foxe", "date_of_birth", "1980-01-01"), "New");
    assert_eq!(say(&m, "Ada Foxe was born on 1990-02-02 and plays piano.", "Ada Foxe", "date_of_birth", "1990-02-02"), "New");
    let ex = m.export_subject("t", "Ada Foxe").unwrap();
    let texts: Vec<String> = ex["episodes"].as_array().unwrap().iter().map(|e| e["text"].as_str().unwrap().to_string()).collect();
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert_eq!(ex["entities"].as_array().unwrap().len(), 2);
    assert!(m.subject_scope("t", "Ada Foxe").unwrap().contains("2 entities"));
    assert_eq!(facts_of(&m, "Ada Foxe [1990-02-02]"), vec![("date_of_birth".to_string(), "1990-02-02".to_string())]);
    assert_eq!(facts_of(&m, "Ada Foxe [1980-01-01]"), vec![("date_of_birth".to_string(), "1980-01-01".to_string())]);
    // The confirmation of one of them says it takes that one only (the owner's re-check of 600).
    let scope = m.subject_scope("t", "Ada Foxe [1990-02-02]").unwrap();
    assert!(scope.contains("one of 2 entities named Ada Foxe") && scope.contains("only that one"), "{scope}");
    assert!(!scope.contains("another name"), "{scope}");
    // A value no entity of that name has is a wrong value, not an entity without facts.
    let v = Viewer { tenant: "t".into(), principal: "p".into(), teams: vec![] };
    assert!(m.entity_facts(&v, "Ada Foxe [1970-01-01]", None, false).is_err());
    assert!(m.entity_facts(&v, "Nobody Known", None, false).unwrap().is_empty());
    // One of them alone.
    let rep = erase_ok(&m, "Ada Foxe [1990-02-02]");
    assert_eq!(rep.entities.len(), 1);
    assert_eq!(m.export_subject("t", "Ada Foxe").unwrap()["episodes"].as_array().unwrap().len(), 1);
    assert_eq!(say(&m, "Ada Foxe was born on 1990-02-02 and plays piano.", "Ada Foxe", "date_of_birth", "1990-02-02"), "New");
    // The bare name erases what is left under it, all of it.
    let rep = erase_ok(&m, "Ada Foxe");
    assert_eq!(rep.entities.len(), 2);
    assert!(m.export_subject("t", "Ada Foxe").is_err());
    assert!(!m.has_subject("t", "Ada Foxe").unwrap());
    let _ = std::fs::remove_dir_all(d);
}

/// OliviaDB/oliviadb#602: titles that imply different people are not folded away (Mr is a man,
/// Mrs, Ms and Miss are women: common usage); a title against no title, and titles that do not
/// say (Dr, Prof), still match.
#[test]
fn titles_that_name_different_people_are_not_folded() {
    let (m, d) = mem("titles", None);
    assert_eq!(lives(&m, "Mr. John Smith", "Oslo"), "New");
    assert_eq!(lives(&m, "Mrs. John Smith", "Oslo"), "New", "Mr and Mrs are two people");
    assert_eq!(lives(&m, "Mr. Sam Taylor", "Oslo"), "New");
    assert_eq!(lives(&m, "Ms. Sam Taylor", "Rome"), "New", "not a Supersede of Mr. Sam Taylor's city");
    assert_eq!(lives(&m, "Mr. Sam Taylor", "Oslo"), "Reinforce");
    assert_eq!(lives(&m, "Mrs. Ann Lee", "Oslo"), "New");
    assert_eq!(lives(&m, "Ms. Ann Lee", "Oslo"), "Reinforce", "Mrs and Ms may be one woman");
    assert_eq!(lives(&m, "Dr. Maria Lopez", "Oslo"), "New");
    assert_eq!(lives(&m, "Maria Lopez", "Oslo"), "Reinforce", "a title against no title keeps the rule");
    assert_eq!(lives(&m, "Prof. Maria Lopez", "Oslo"), "Reinforce");
    let _ = std::fs::remove_dir_all(d);
}

/// OliviaDB/oliviadb#603: a name that matches an entity only through an initial is not a match
/// when the entity is known under a different full given name, whatever the order of the
/// writes; a short form common to two given names (Ted: Edward, Theodore) is ambiguous.
#[test]
fn the_one_entity_guard_does_not_depend_on_the_order_of_the_writes() {
    for (tag, order) in [("a", ["J. Smithe", "John Smithe", "Jane Smithe"]), ("b", ["John Smithe", "J. Smithe", "Jane Smithe"])] {
        let (m, d) = mem(&format!("guard-{tag}"), None);
        let got: Vec<String> = order.iter().map(|n| lives(&m, n, "Oslo")).collect();
        // John and Jane are never one entity: Jane is New, and the first two are one entity.
        assert_eq!(got, ["New", "Reinforce", "New"], "{order:?}");
        assert_eq!(lives(&m, "Jane Smithe", "Rome"), "Supersede", "Jane keeps her own city: {order:?}");
        assert_eq!(lives(&m, "John Smithe", "Oslo"), "Reinforce", "John's city is untouched: {order:?}");
        let _ = std::fs::remove_dir_all(d);
    }
    let (m, d) = mem("ted", None);
    assert_eq!(lives(&m, "Theodore Moore", "Oslo"), "New");
    assert_eq!(lives(&m, "Edward Moore", "Rome"), "New");
    assert_eq!(lives(&m, "Ted Moore", "Bergen"), "New", "Ted is short for either: no join");
    assert_eq!(lives(&m, "Theodore Moore", "Oslo"), "Reinforce");
    assert_eq!(lives(&m, "Edward Moore", "Rome"), "Reinforce");
    let _ = std::fs::remove_dir_all(d);
}

/// #603: the names an entity was joined under are kept, so the guard holds after a reopen.
#[test]
fn the_names_of_an_entity_guard_a_join_after_a_reopen() {
    let (m, d) = mem("guard-reopen", None);
    assert_eq!(lives(&m, "J. Smithe", "Oslo"), "New");
    assert_eq!(lives(&m, "John Smithe", "Oslo"), "Reinforce");
    drop(m);
    let m = open(&d, None);
    assert_eq!(lives(&m, "Jane Smithe", "Oslo"), "New");
    let _ = std::fs::remove_dir_all(d);
}

/// #604: an alias route that takes an empty name, the entity's own name or a name of thousands
/// of characters is refused (names are at most 512 bytes, as an entity or attribute of a claim);
/// nothing is created by a refused call.
#[test]
fn add_alias_refuses_empty_own_and_overlong_names() {
    let (m, d) = mem("alias-checks", None);
    assert_eq!(lives(&m, "Brian Cole", "Oslo"), "New");
    for (entity, alias) in [("Brian Cole", ""), ("Brian Cole", "   "), ("", "X"), ("  ", "X"), ("Brian Cole", "Brian Cole"), ("Brian Cole", " brian  cole. ")] {
        let e = m.add_alias("t", entity, alias).unwrap_err();
        assert!(matches!(e, MemError::Invalid(_)), "{entity:?} / {alias:?}: {e}");
    }
    let long = "x".repeat(5000);
    assert!(matches!(m.add_alias("t", "Brian Cole", &long), Err(MemError::Invalid(_))));
    assert!(matches!(m.add_alias("t", &long, "B. Cole"), Err(MemError::Invalid(_))));
    // the entity's own name by another alias of it is fine, and a refused call left no entity behind
    m.add_alias("t", "Brian Cole", "B. Cole").unwrap();
    m.add_alias("t", "B. Cole", "B. Cole").unwrap_err();
    assert_eq!(lives(&m, "B. Cole", "Oslo"), "Reinforce");
    let _ = std::fs::remove_dir_all(d);
}

/// #605: the answer of a write names the entity a new name was joined to and the rule, so an
/// agent can tell the user "filed under Katherine Hales" and report a wrong join.
#[test]
fn a_remember_answer_says_that_its_name_was_joined() {
    let (m, d) = mem("matched", None);
    let write = |step: &str, name: &str, city: &str| {
        m.remember(&Remember {
            tenant: "t".into(),
            principal: "p".into(),
            thread: "main".into(),
            step_id: step.into(),
            text: format!("{name} lives in {city}."),
            at_ms: Some(1_700_000_000_000),
            entities: vec![name.into()],
            claims: vec![ClaimIn { entity: name.into(), attr: "city".into(), value: city.into(), valid_from: None, inferred: false }],
            durability: Durability::Session,
            visibility: Visibility::Tenant,
        })
        .unwrap()
    };
    let first = write("k1", "Katherine Hales", "Oslo");
    assert!(first.matched.is_empty(), "a new entity joins nothing: {:?}", first.matched);
    let second = write("k2", "Kathy Hales", "Bergen");
    assert_eq!(second.matched.len(), 1, "{:?}", second.matched);
    let j = &second.matched[0];
    assert_eq!((j.name.as_str(), j.entity.as_str(), j.rule.as_str()), ("Kathy Hales", "Katherine Hales", "nickname"));
    assert!((j.score - 0.95).abs() < 1e-6, "{}", j.score);
    // the same name again is the alias now: no join to report
    assert!(write("k3", "Kathy Hales", "Bergen").matched.is_empty());
    // an initial, with its rule
    assert_eq!(write("k4", "K. Hales", "Bergen").matched[0].rule, "initial");
    let _ = std::fs::remove_dir_all(d);
}

/// OliviaDB/oliviadb#694: a claim records the joined name it came in under, so taking the join
/// back moves its claims to the entity of that name and the claim they had replaced holds again.
#[test]
fn undoing_a_join_moves_its_claims_back() {
    let (m, d) = mem("undo-move", None);
    assert_eq!(lives(&m, "John Smyth", "Lyon"), "New");
    assert_eq!(say(&m, "John Smyth works at Zentrix.", "John Smyth", "employer", "Zentrix"), "New");
    assert_eq!(lives(&m, "J. Smyth", "Paris"), "Supersede", "joined by the initial rule");
    assert_eq!(facts_of(&m, "John Smyth"), vec![("employer".to_string(), "Zentrix".to_string()), ("location".to_string(), "Paris".to_string())]);
    assert_eq!(m.remove_alias("t", "John Smyth", "J. Smyth").unwrap(), 1);
    // Paris is Jane's: it is no longer John's, and his Lyon holds again.
    assert_eq!(facts_of(&m, "John Smyth"), vec![("employer".to_string(), "Zentrix".to_string()), ("location".to_string(), "Lyon".to_string())]);
    assert_eq!(facts_of(&m, "J. Smyth"), vec![("location".to_string(), "Paris".to_string())]);
    // Recall finds the fact under the new entity only.
    let v = Viewer { tenant: "t".into(), principal: "p".into(), teams: vec![] };
    let hits = m.entity_facts(&v, "J. Smyth", None, true).unwrap();
    assert!(hits.iter().all(|f| f.value != "Lyon"));
    // A second removal has nothing to remove; the moved claim is not moved again.
    assert!(matches!(m.remove_alias("t", "John Smyth", "J. Smyth"), Err(MemError::NotFound(_))));
    // After a restart the state is the same, and erasing J. Smyth takes only Paris.
    drop(m);
    let m = open(&d, None);
    assert_eq!(facts_of(&m, "J. Smyth"), vec![("location".to_string(), "Paris".to_string())]);
    assert_eq!(facts_of(&m, "John Smyth")[1], ("location".to_string(), "Lyon".to_string()));
    let rep = erase_ok(&m, "J. Smyth");
    assert_eq!(rep.entities.len(), 1);
    assert_eq!(rep.claims_deleted, 1);
    assert_eq!(facts_of(&m, "John Smyth"), vec![("employer".to_string(), "Zentrix".to_string()), ("location".to_string(), "Lyon".to_string())]);
    let _ = std::fs::remove_dir_all(d);
}

/// The entities a write was joined to by a similar name, as `principal` sees it.
fn matched(m: &Memory, principal: &str, entity: &str, visibility: Visibility) -> Vec<String> {
    let n = STEP.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let r = m
        .remember(&Remember {
            tenant: "t".into(),
            principal: principal.into(),
            thread: format!("thread-{principal}"),
            step_id: format!("s{n}"),
            text: format!("{entity} lives in Oslo."),
            at_ms: Some(1_700_000_000_000 + n * 1000),
            entities: vec![entity.into()],
            claims: vec![ClaimIn { entity: entity.into(), attr: "location".into(), value: "Oslo".into(), valid_from: None, inferred: false }],
            durability: Durability::Session,
            visibility,
        })
        .unwrap();
    r.matched.into_iter().map(|j| j.entity).collect()
}

/// A name is handed to another writer only with a record he can read. An entity whose only
/// record is private and one that an erasure left with none answer him alike.
#[test]
fn a_similar_name_joins_only_an_entity_with_a_record_the_writer_reads() {
    // Seen by the writer: joined, as before.
    let (m, d) = mem("seen", None);
    assert!(matched(&m, "p", "Acme Corp", Visibility::Tenant).is_empty());
    assert_eq!(matched(&m, "q", "Acme, Inc.", Visibility::Tenant), ["Acme Corp"]);
    let _ = std::fs::remove_dir_all(d);
    // Private to another principal.
    let (m, d) = mem("unseen", None);
    assert!(matched(&m, "p", "Acme Corp", Visibility::Private).is_empty());
    assert!(matched(&m, "q", "Acme, Inc.", Visibility::Tenant).is_empty());
    let _ = std::fs::remove_dir_all(d);
    // Left with no record: the only episode that mentioned it named a person who is erased.
    let (m, d) = mem("emptied", None);
    m.remember(&Remember {
        tenant: "t".into(),
        principal: "p".into(),
        thread: "main".into(),
        step_id: "both".into(),
        text: "Jane Smith visited Acme Corp.".into(),
        at_ms: Some(1_700_000_000_000),
        entities: vec!["Jane Smith".into(), "Acme Corp".into()],
        claims: vec![],
        durability: Durability::Session,
        visibility: Visibility::Tenant,
    })
    .unwrap();
    m.erase_subject("t", "Jane Smith").unwrap();
    assert!(matched(&m, "q", "Acme, Inc.", Visibility::Tenant).is_empty());
    let _ = std::fs::remove_dir_all(d);
}

/// Two forms of one name in one call are one entity, though it has no record yet.
#[test]
fn two_forms_of_a_name_in_one_call_are_one_entity() {
    let (m, d) = mem("one-call", None);
    let r = m
        .remember(&Remember {
            tenant: "t".into(),
            principal: "p".into(),
            thread: "main".into(),
            step_id: "one".into(),
            text: "Acme Corp is in Turin.".into(),
            at_ms: Some(1_700_000_000_000),
            entities: vec!["Acme Corp".into(), "Acme, Inc.".into()],
            claims: vec![],
            durability: Durability::Session,
            visibility: Visibility::Tenant,
        })
        .unwrap();
    assert_eq!(r.matched.iter().map(|j| j.entity.as_str()).collect::<Vec<_>>(), ["Acme Corp"]);
    let _ = std::fs::remove_dir_all(d);
}
