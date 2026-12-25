// SPDX-License-Identifier: Apache-2.0
//! The format mark of a memory directory (`oliviadb_memory::format`): a version that does
//! not know the level or a feature of the directory refuses it (OliviaDB/oliviadb#154).

use oliviadb_memory::*;

fn dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-mem-format-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn open(d: &std::path::Path) -> Result<Memory, MemError> {
    Memory::open(Config::new(d, oliviadb_testkit::key("master-154")))
}

fn mark(d: &std::path::Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(d.join("FORMAT")).unwrap()).unwrap()
}

#[test]
fn a_new_directory_gets_a_mark_and_opens_again() {
    let d = dir("new");
    drop(open(&d).unwrap());
    let m = mark(&d);
    assert_eq!(m["oliviadb_format"], format::FORMAT);
    assert_eq!(m["features"], serde_json::json!([]));
    drop(open(&d).unwrap());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_directory_of_a_newer_format_is_refused_naming_its_version() {
    let d = dir("newer");
    drop(open(&d).unwrap());
    std::fs::write(d.join("FORMAT"), r#"{"oliviadb_format":99,"written_by":"9.9.9","features":["time travel"]}"#).unwrap();
    let e = open(&d).err().expect("refused").to_string();
    assert!(e.contains("9.9.9") && e.contains("time travel") && e.contains("restore the backup"), "{e}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_feature_this_version_does_not_know_is_refused_even_at_a_known_level() {
    let d = dir("feature");
    drop(open(&d).unwrap());
    std::fs::write(d.join("FORMAT"), r#"{"oliviadb_format":1,"written_by":"1.2.0","features":["multi-valued attributes","graph facts"]}"#).unwrap();
    let e = open(&d).err().expect("refused").to_string();
    assert!(e.contains("graph facts") && e.contains("1.2.0"), "{e}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn declaring_many_records_the_feature_before_the_first_use() {
    let d = dir("many");
    let m = open(&d).unwrap();
    assert_eq!(mark(&d)["features"], serde_json::json!([]));
    m.declare_cardinality("acme", "spoken language", Cardinality::Many).unwrap();
    assert_eq!(mark(&d)["features"], serde_json::json!(["multi-valued attributes"]));
    drop(m);
    drop(open(&d).unwrap());
    let _ = std::fs::remove_dir_all(&d);
}

/// Every way of opening the directory is guarded: the tools that open the trees themselves
/// (index build), and the handover of trees a replica opened, refuse a newer mark.
#[test]
fn the_other_open_paths_refuse_a_newer_mark_too() {
    let d = dir("paths");
    drop(open(&d).unwrap());
    let mark = r#"{"oliviadb_format":99,"written_by":"9.9.9","features":[]}"#;
    std::fs::write(d.join("FORMAT"), mark).unwrap();
    let cfg = || Config::new(&d, oliviadb_testkit::key("master-154"));
    let e = Memory::build_index(cfg(), |_, _| {}).expect_err("build_index refused").to_string();
    assert!(e.contains("9.9.9"), "{e}");
    let e = Memory::drop_index(cfg()).expect_err("drop_index refused").to_string();
    assert!(e.contains("9.9.9"), "{e}");
    assert_eq!(std::fs::read_to_string(d.join("FORMAT")).unwrap(), mark, "the mark is untouched");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn opening_rewrites_the_mark_to_this_level_and_version_keeping_the_features() {
    let d = dir("rewrite");
    drop(open(&d).unwrap());
    // A directory a 0.4-era build marked: level 1, another writer, a feature this version knows.
    std::fs::write(d.join("FORMAT"), r#"{"oliviadb_format":1,"written_by":"0.4.9","features":["multi-valued attributes"]}"#).unwrap();
    // Raising the level of data is allowed only to a caller that took the backup (oliviadb-ops upgrade).
    let mut cfg = Config::new(&d, oliviadb_testkit::key("master-154"));
    cfg.allow_format_upgrade = true;
    drop(Memory::open(cfg).unwrap());
    let m = mark(&d);
    assert_eq!(m["oliviadb_format"], format::FORMAT);
    assert_eq!(m["written_by"], format::VERSION);
    assert_eq!(m["features"], serde_json::json!(["multi-valued attributes"]));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn an_older_build_refuses_the_level_a_newer_one_raised_and_names_it() {
    let d = dir("older");
    drop(open(&d).unwrap());
    // What the next level's build leaves: this build must stop, say who wrote it and what to do.
    let next = 3; // 0.5.0 writes level 2; level 3 is a later build's
    std::fs::write(d.join("FORMAT"), format!(r#"{{"oliviadb_format":{next},"written_by":"0.5.9","features":[]}}"#)).unwrap();
    let e = open(&d).err().expect("refused").to_string();
    assert!(
        e.contains("0.5.9") && e.contains(&format!("format {next}")) && e.contains(&format!("format {})", format::FORMAT)) && e.contains("restore the backup"),
        "{e}"
    );
    // Refused means untouched: the mark still names the writer that raised the level.
    assert_eq!(mark(&d)["written_by"], "0.5.9");
    let _ = std::fs::remove_dir_all(&d);
}

/// Data of an earlier level (or none: 0.4.0 wrote no mark) is not raised by a caller that did not
/// say it has the backup; the refusal names the way and leaves everything as it was.
#[test]
fn data_of_an_earlier_level_is_not_raised_without_the_upgrade_permission() {
    for (tag, old) in [("lvl1", Some(r#"{"oliviadb_format":1,"written_by":"0.4.9","features":[]}"#)), ("nomark", None)] {
        let d = dir(tag);
        drop(open(&d).unwrap());
        match old {
            Some(m) => std::fs::write(d.join("FORMAT"), m).unwrap(),
            None => std::fs::remove_file(d.join("FORMAT")).unwrap(),
        }
        let before = std::fs::read_to_string(d.join("FORMAT")).ok();
        assert!(format::pending(&d).unwrap().is_some());
        let e = open(&d).err().expect("refused").to_string();
        assert!(e.contains("oliviadb upgrade") && e.contains("upgrade_backup") && e.contains("format 2"), "{e}");
        assert_eq!(std::fs::read_to_string(d.join("FORMAT")).ok(), before, "the mark is untouched");
        let _ = std::fs::remove_dir_all(&d);
    }
    // A new directory is not pending.
    let d = dir("fresh");
    assert_eq!(format::pending(&d).unwrap(), None);
    let _ = std::fs::remove_dir_all(&d);
}

/// 0.6 rewrites a record without the members it does not know, so a claim retracted by 0.6
/// lost the alias link (`via`) and `remove_alias` of 0.7 left the claim on the other entity,
/// where erasing the alias name misses it. The directory therefore records the feature with
/// the first record that carries such a link, and a version that does not know it refuses it.
const LINKS: &str = "alias links and derived_from";

fn remember(step: &str, text: &str, claims: &[(&str, &str)]) -> Remember {
    Remember {
        tenant: "acme".into(),
        principal: "agent".into(),
        thread: "t".into(),
        step_id: step.into(),
        text: text.into(),
        at_ms: None,
        entities: vec!["Ann Lee".into()],
        claims: claims
            .iter()
            .map(|(e, v)| ClaimIn { entity: (*e).into(), attr: "drink".into(), value: (*v).into(), valid_from: None, inferred: false })
            .collect(),
        durability: Durability::Durable,
        visibility: Visibility::Tenant,
    }
}

#[test]
fn a_claim_under_an_alias_records_the_feature_and_nothing_else_does() {
    let d = dir("via");
    let m = open(&d).unwrap();
    m.remember(&remember("s1", "Ann Lee likes water", &[("Ann Lee", "water")])).unwrap();
    m.add_alias("acme", "Ann Lee", "Annie").unwrap();
    m.state.put("acme", "agent", &["n".to_string()], "k", serde_json::json!(1), &state::Put::default()).unwrap();
    assert_eq!(mark(&d)["features"], serde_json::json!([]), "no record carries a link yet: 0.6 may go on opening it");
    m.remember(&remember("s2", "Annie likes tea", &[("Annie", "tea")])).unwrap();
    assert_eq!(mark(&d)["features"], serde_json::json!([LINKS]));
    drop(m);
    drop(open(&d).unwrap());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn derived_from_of_an_episode_or_a_state_document_records_the_feature() {
    for how in ["episode", "put", "transaction"] {
        let d = dir(how);
        let m = open(&d).unwrap();
        let e = m.remember(&remember("s1", "Ann Lee likes water", &[])).unwrap().episode;
        let ns = ["n".to_string()];
        let from = state::Put { derived_from: vec![e], ..state::Put::default() };
        assert_eq!(mark(&d)["features"], serde_json::json!([]), "{how}");
        match how {
            "episode" => drop(m.remember_derived(&remember("s2", "summary: water", &[]), &[e]).unwrap()),
            "put" => drop(m.state.put("acme", "agent", &ns, "k", serde_json::json!(1), &from).unwrap()),
            _ => drop(m.state.append("acme", "agent", &ns, serde_json::json!(1), &from).unwrap()),
        }
        assert_eq!(mark(&d)["features"], serde_json::json!([LINKS]), "{how}");
        drop(m);
        let _ = std::fs::remove_dir_all(&d);
    }
}

/// The mark is written before the record: when it cannot be written, nothing is stored.
#[test]
fn no_record_without_its_mark() {
    let d = dir("unmarkable");
    let m = open(&d).unwrap();
    let e = m.remember(&remember("s1", "Ann Lee likes water", &[])).unwrap().episode;
    let ns = ["n".to_string()];
    // A directory in the way of the temporary file the mark is written through.
    std::fs::create_dir(d.join("FORMAT.tmp")).unwrap();
    let from = state::Put { derived_from: vec![e], ..state::Put::default() };
    m.state.put("acme", "agent", &ns, "k", serde_json::json!(1), &from).unwrap_err();
    m.remember_derived(&remember("s2", "summary: water", &[]), &[e]).unwrap_err();
    assert!(m.state.get("acme", "agent", &ns, "k").unwrap().is_none());
    std::fs::remove_dir(d.join("FORMAT.tmp")).unwrap();
    // The step was not used up: the same call now stores it.
    assert!(!m.remember_derived(&remember("s2", "summary: water", &[]), &[e]).unwrap().replayed);
    assert_eq!(mark(&d)["features"], serde_json::json!([LINKS]));
    let _ = std::fs::remove_dir_all(&d);
}

/// Replication and snapshots copy the trees, not the mark: the records in the trees name the
/// features, and opening the directory puts them into its mark again.
#[test]
fn the_trees_carry_the_features_the_mark_names() {
    for feature in [LINKS, format::MULTI_VALUED] {
        let d = dir(if feature == LINKS { "carry-links" } else { "carry-many" });
        let m = open(&d).unwrap();
        if feature == LINKS {
            m.state
                .put(
                    "acme",
                    "agent",
                    &["n".to_string()],
                    "k",
                    serde_json::json!(1),
                    &state::Put { derived_from: vec![m.remember(&remember("s1", "water", &[])).unwrap().episode], ..state::Put::default() },
                )
                .unwrap();
        } else {
            m.declare_cardinality("acme", "spoken language", Cardinality::Many).unwrap();
        }
        drop(m);
        // As a node has the trees and not the mark of the node that wrote them.
        std::fs::write(d.join("FORMAT"), r#"{"oliviadb_format":2,"written_by":"0.7.0","features":[]}"#).unwrap();
        drop(open(&d).unwrap());
        assert_eq!(mark(&d)["features"], serde_json::json!([feature]));
        let _ = std::fs::remove_dir_all(&d);
    }
}

/// Ordinary use leaves no record and no feature, also with an alias nobody has written a claim
/// under: an older version goes on opening the directory. Opening it again adds the features of
/// the records in the trees, so a list that stays empty says there is none.
#[test]
fn ordinary_use_writes_no_feature_record() {
    let d = dir("ordinary");
    let m = open(&d).unwrap();
    m.remember(&remember("s1", "Ann Lee likes water", &[("Ann Lee", "water")])).unwrap();
    m.remember(&remember("s2", "Ann Lee likes tea now", &[("Ann Lee", "tea")])).unwrap();
    let mut session = remember("s3", "Ann Lee is here", &[]);
    session.durability = Durability::Session;
    m.remember(&session).unwrap();
    m.add_alias("acme", "Ann Lee", "Annie").unwrap();
    let ns = ["n".to_string()];
    m.state.put("acme", "agent", &ns, "k", serde_json::json!(1), &state::Put::default()).unwrap();
    m.state.append("acme", "agent", &ns, serde_json::json!(2), &state::Put::default()).unwrap();
    drop(m);
    drop(open(&d).unwrap());
    assert_eq!(mark(&d)["features"], serde_json::json!([]));
    let _ = std::fs::remove_dir_all(&d);
}
