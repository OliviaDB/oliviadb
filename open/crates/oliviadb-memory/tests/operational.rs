// SPDX-License-Identifier: Apache-2.0
//! Layer 1 through an agent view, over an in-memory source: row predicates on ancestors,
//! visibility, masks, derived fields, opaque names, events, and search that leaks
//! nothing hidden.

use oliviadb_memory::operational::*;
use oliviadb_memory::{MaskHow, Op, Policy, Predicate};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

type Fields = Vec<(String, String)>;
type Entry = (u64, String, Vec<PathElem>, Option<Fields>);

/// Versioned nodes: (version, collection, path, fields or None for deleted).
#[derive(Default)]
struct Mem {
    log: Mutex<Vec<Entry>>,
}

fn pe(ty: &str, key: Option<&str>, nth: u32) -> PathElem {
    PathElem { ty: ty.into(), key: key.map(String::from), nth }
}

impl Mem {
    fn put(&self, v: u64, path: Vec<PathElem>, f: Option<&[(&str, &str)]>) {
        self.log.lock().unwrap().push((v, "ORG".into(), path, f.map(|f| f.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect())));
    }
    fn state(&self, at: u64) -> Vec<NodeData> {
        let mut m: Vec<(Vec<PathElem>, Fields)> = vec![];
        for (v, _, p, f) in self.log.lock().unwrap().iter() {
            if *v > at {
                continue;
            }
            match f {
                Some(f) => {
                    m.retain(|(q, _)| q != p);
                    m.push((p.clone(), f.clone()));
                }
                None => m.retain(|(q, _)| !q.starts_with(p.as_slice())),
            }
        }
        m.sort_by(|a, b| a.0.cmp(&b.0));
        m.into_iter().map(|(path, fields)| NodeData { path, fields }).collect()
    }
}

impl OperationalSource for Mem {
    fn collections(&self) -> Vec<CollectionDesc> {
        let f = |n: &str| FieldDesc::plain(n, ValueKind::Text);
        let mut level = f("LEVEL");
        level.labels = vec![("1".into(), "JUNIOR".into()), ("2".into(), "SENIOR".into())];
        let mut meaning = FieldDesc::plain("LEVEL-MEANING", ValueKind::Code);
        meaning.derived_from = vec!["LEVEL".into()];
        let t = |name: &str, parent: Option<&str>, key: Option<&str>, fields: Vec<FieldDesc>| TypeDesc {
            name: name.into(),
            parent: parent.map(String::from),
            description: None,
            key: key.map(String::from),
            unique_key: key.is_some(),
            fields,
            read_by: vec![],
            written_by: vec![],
        };
        vec![CollectionDesc {
            name: "ORG".into(),
            description: None,
            types: vec![
                t("DEPT", None, Some("ID"), vec![f("ID"), f("REGION")]),
                t("EMP", Some("DEPT"), Some("EID"), vec![f("EID"), f("NAME"), f("SSN"), level, meaning]),
                t("MEMO", Some("EMP"), None, vec![f("TEXT")]),
            ],
        }]
    }
    fn version(&self) -> u64 {
        self.log.lock().unwrap().iter().map(|x| x.0).max().unwrap_or(0)
    }
    fn position(&self) -> u64 {
        self.version()
    }
    fn version_at(&self, _: &str, t: u64) -> Result<Option<u64>, String> {
        Ok(Some(t))
    }
    fn lineage(&self, _: &str, path: &[PathElem], at: u64) -> Result<Option<Vec<NodeData>>, String> {
        let st = self.state(at);
        let mut out = vec![];
        for i in 1..=path.len() {
            match st.iter().find(|n| n.path == path[..i]) {
                Some(n) => out.push(n.clone()),
                None => return Ok(None),
            }
        }
        Ok(Some(out))
    }
    fn children(&self, _: &str, parent: &[PathElem], ty: &str, at: u64, after: Option<&PathElem>, limit: usize) -> Result<Vec<NodeData>, String> {
        Ok(self
            .state(at)
            .into_iter()
            .filter(|n| n.path.len() == parent.len() + 1 && n.path.starts_with(parent) && n.ty() == ty && after.is_none_or(|a| n.path.last().unwrap() > a))
            .take(limit)
            .collect())
    }
    fn record(&self, _: &str, root: &PathElem, at: u64) -> Result<Vec<NodeData>, String> {
        Ok(self.state(at).into_iter().filter(|n| n.path[0] == *root).collect())
    }
    fn changes_since(&self, after: u64) -> Result<Vec<SourceChange>, String> {
        Ok(self
            .log
            .lock()
            .unwrap()
            .iter()
            .filter(|x| x.0 > after)
            .map(|(v, c, p, f)| SourceChange {
                collection: c.clone(),
                path: if p.last().unwrap().key.is_none() {
                    let mut q = p.clone();
                    q.last_mut().unwrap().nth = 0;
                    q
                } else {
                    p.clone()
                },
                op: if f.is_some() { ChangeOp::Replace } else { ChangeOp::Delete },
                version: *v,
                source_time: *v,
            })
            .collect())
    }
}

fn source() -> Arc<Mem> {
    let m = Arc::new(Mem::default());
    for (d, r) in [("D1", "EU"), ("D2", "US")] {
        m.put(1, vec![pe("DEPT", Some(d), 1)], Some(&[("ID", d), ("REGION", r)]));
    }
    m.put(
        1,
        vec![pe("DEPT", Some("D1"), 1), pe("EMP", Some("E1"), 1)],
        Some(&[("EID", "E1"), ("NAME", "Mariana Quist"), ("SSN", "123-45-6789"), ("LEVEL", "2"), ("LEVEL-MEANING", "SENIOR")]),
    );
    m.put(
        1,
        vec![pe("DEPT", Some("D2"), 1), pe("EMP", Some("E2"), 1)],
        Some(&[("EID", "E2"), ("NAME", "Oskar Brandt"), ("SSN", "987-65-4321"), ("LEVEL", "1"), ("LEVEL-MEANING", "JUNIOR")]),
    );
    m.put(1, vec![pe("DEPT", Some("D1"), 1), pe("EMP", Some("E1"), 1), pe("MEMO", None, 1)], Some(&[("TEXT", "relocation approved")]));
    m
}

fn policy(preds: Vec<Predicate>, masks: Vec<(&str, MaskHow)>, attrs: Option<Vec<&str>>) -> HashMap<String, Policy> {
    HashMap::from([(
        "ORG".to_string(),
        Policy {
            name: "p".into(),
            all_entities: preds.is_empty(),
            predicates: preds,
            attributes: attrs.map(|a| a.into_iter().map(String::from).collect()),
            masks: masks.into_iter().map(|(a, m)| (a.to_string(), m)).collect(),
            mask_personal_data: false,
        },
    )])
}

fn region_eu() -> Vec<Predicate> {
    vec![Predicate { attr: "DEPT.REGION".into(), op: Op::Eq, values: vec!["$user.region".into()] }]
}

fn user() -> HashMap<String, String> {
    HashMap::from([("region".to_string(), "EU".to_string())])
}

#[test]
fn predicates_on_ancestors_masks_and_search() {
    let src = source();
    let v =
        AgentView::new(src.clone(), policy(region_eu(), vec![("EMP.SSN", MaskHow::Redact), ("EMP.NAME", MaskHow::Partial(4))], None), user(), None).unwrap();
    let n = v.read("ORG/DEPT=D1/EMP=E1", None, None, 10).unwrap();
    assert_eq!(n["node"]["fields"]["SSN"], "[masked]");
    assert_eq!(n["node"]["fields"]["NAME"], "*********uist");
    assert_eq!(n["node"]["fields"]["LEVEL-MEANING"], "SENIOR");
    // The predicate on the department guards its employees: E2 is in the US department.
    assert_eq!(v.read("ORG/DEPT=D2/EMP=E2", None, None, 10).unwrap_err(), v.read("ORG/DEPT=D9", None, None, 10).unwrap_err());
    for q in ["123-45-6789", "123", "Mariana", "Oskar", "Brandt", "987", "US", "D2"] {
        assert!(v.recall(q, 400, None).unwrap().items.is_empty(), "{q}");
    }
    assert_eq!(v.recall("relocation", 400, None).unwrap().items[0].path, "ORG/DEPT=D1/EMP=E1/MEMO[1]");
    // A masked source field redacts what is derived from it; an invisible one hides it.
    let v2 = AgentView::new(src.clone(), policy(region_eu(), vec![("EMP.LEVEL", MaskHow::Token)], None), user(), None).unwrap();
    assert_eq!(v2.read("ORG/DEPT=D1/EMP=E1", None, None, 10).unwrap()["node"]["fields"]["LEVEL-MEANING"], "[masked]");
    assert!(v2.recall("senior", 400, None).unwrap().items.is_empty());
    let attrs = vec!["DEPT", "DEPT.ID", "EMP", "EMP.EID", "EMP.LEVEL-MEANING"];
    let v3 = AgentView::new(src.clone(), policy(region_eu(), vec![], Some(attrs)), user(), None).unwrap();
    assert_eq!(v3.read("ORG/DEPT=D1/EMP=E1", None, None, 10).unwrap()["node"]["fields"], serde_json::json!({"EID": "E1"}));
    // MEMO is not named: not visible, not searchable.
    assert!(v3.read("ORG/DEPT=D1/EMP=E1/MEMO[1]", None, None, 10).is_err());
    assert!(v3.recall("relocation", 400, None).unwrap().items.is_empty());
    // A policy without predicates must say so.
    let mut bad = policy(vec![], vec![], None);
    bad.get_mut("ORG").unwrap().all_entities = false;
    assert!(AgentView::new(src, bad, user(), None).is_err());
}

#[test]
fn opaque_names_and_events() {
    let src = source();
    let v = AgentView::new(src.clone(), policy(region_eu(), vec![("EMP.EID", MaskHow::Token)], None), user(), None).unwrap();
    let emps = v.read("ORG/DEPT=D1/EMP", None, None, 10).unwrap();
    let p = emps["nodes"][0]["path"].as_str().unwrap().to_string();
    assert!(p.starts_with("ORG/DEPT=D1/EMP=~"), "{p}");
    assert!(v.read("ORG/DEPT=D1/EMP=E1", None, None, 10).is_err());
    assert!(v.read(&p, None, None, 10).is_ok());
    // Events: a change only to a masked field is not reported; one to a visible field
    // is; a memo added (a twin the source cannot name) is reported at its listing path;
    // nothing about the hidden department.
    src.put(
        2,
        vec![pe("DEPT", Some("D1"), 1), pe("EMP", Some("E1"), 1)],
        Some(&[("EID", "E1"), ("NAME", "Mariana Quist"), ("SSN", "000"), ("LEVEL", "2"), ("LEVEL-MEANING", "SENIOR")]),
    );
    let v_ssn = AgentView::new(src.clone(), policy(region_eu(), vec![("EMP.SSN", MaskHow::Redact)], None), user(), None).unwrap();
    assert!(v_ssn.events_since(1).unwrap().0.is_empty());
    src.put(
        3,
        vec![pe("DEPT", Some("D1"), 1), pe("EMP", Some("E1"), 1)],
        Some(&[("EID", "E1"), ("NAME", "Mariana Quist-Lee"), ("SSN", "000"), ("LEVEL", "2"), ("LEVEL-MEANING", "SENIOR")]),
    );
    src.put(4, vec![pe("DEPT", Some("D1"), 1), pe("EMP", Some("E1"), 1), pe("MEMO", None, 2)], Some(&[("TEXT", "badge issued")]));
    src.put(5, vec![pe("DEPT", Some("D2"), 1), pe("EMP", Some("E2"), 1)], None);
    let (evs, reached) = v_ssn.events_since(1).unwrap();
    let got: Vec<&str> = evs.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(got, ["ORG/DEPT=D1/EMP=E1", "ORG/DEPT=D1/EMP=E1/MEMO"]);
    assert_eq!(reached, 5);
    assert_eq!(v_ssn.recall("badge", 400, None).unwrap().items.len(), 1);
}

/// The change stream: records before and after as the agent sees them, positions that
/// resume inside one source time, the same keys when a consumer reads again, and
/// positions valid on a copy of the view with the same key.
#[test]
fn change_stream() {
    let src = source();
    let mk = |key: [u8; 32]| {
        let mut v = AgentView::new(src.clone(), policy(region_eu(), vec![("EMP.SSN", MaskHow::Redact)], None), user(), None).unwrap();
        v.set_key(key);
        v
    };
    let v = mk([1; 32]);
    let now = v.changes("now", 10).unwrap();
    assert!(now.0.is_empty());
    // Source time 2: E1's level changes (seen), E2's (in the US department: not seen),
    // E1's SSN alone (masked: what the agent sees does not change, no record).
    let e1 = vec![pe("DEPT", Some("D1"), 1), pe("EMP", Some("E1"), 1)];
    src.put(2, e1.clone(), Some(&[("EID", "E1"), ("NAME", "Mariana Quist"), ("SSN", "123-45-6789"), ("LEVEL", "1"), ("LEVEL-MEANING", "JUNIOR")]));
    src.put(
        2,
        vec![pe("DEPT", Some("D2"), 1), pe("EMP", Some("E2"), 1)],
        Some(&[("EID", "E2"), ("NAME", "Oskar Brandt"), ("SSN", "0"), ("LEVEL", "2"), ("LEVEL-MEANING", "SENIOR")]),
    );
    src.put(3, e1.clone(), Some(&[("EID", "E1"), ("NAME", "Mariana Quist"), ("SSN", "000-00-0000"), ("LEVEL", "1"), ("LEVEL-MEANING", "JUNIOR")]));
    src.put(4, vec![pe("DEPT", Some("D1"), 1), pe("EMP", Some("E1"), 1), pe("MEMO", None, 1)], None);
    let (all, end) = v.changes("start", 100).unwrap();
    let got: Vec<(String, String, u64)> =
        all.iter().map(|r| (serde_json::to_value(r.op).unwrap().as_str().unwrap().to_string(), r.path.clone(), r.source_time)).collect();
    assert_eq!(
        got,
        [
            ("insert".into(), "ORG/DEPT=D1".into(), 1),
            ("insert".into(), "ORG/DEPT=D1/EMP=E1".into(), 1),
            // The fixture reports changes of unkeyed twins without their occurrence
            // (like a source without a unique key): at the listing path, with the
            // source's operation and no fields.
            ("replace".into(), "ORG/DEPT=D1/EMP=E1/MEMO".into(), 1),
            ("replace".into(), "ORG/DEPT=D1/EMP=E1".into(), 2),
            ("delete".into(), "ORG/DEPT=D1/EMP=E1/MEMO".into(), 4),
        ]
    );
    assert!(all[2].occurrence_unknown && all[2].after.is_none() && !all[3].occurrence_unknown);
    let ins = &all[1];
    assert_eq!(ins.before, None);
    assert_eq!(ins.after.as_ref().unwrap()["SSN"], "[masked]");
    assert_eq!(ins.after.as_ref().unwrap()["NAME"], "Mariana Quist");
    let rep = &all[3];
    assert_eq!((rep.before.as_ref().unwrap()["LEVEL"].as_str(), rep.after.as_ref().unwrap()["LEVEL"].as_str()), ("2", "1"));
    // Keys differ between records; nothing after the end.
    let keys: std::collections::HashSet<&str> = all.iter().map(|r| r.key.as_str()).collect();
    assert_eq!(keys.len(), all.len());
    assert!(v.changes(&end, 100).unwrap().0.is_empty());
    // Two at a time: the first batch stops inside source time 1; resuming gives the
    // rest, with the same keys.
    let mut pos = "start".to_string();
    let mut parts = vec![];
    loop {
        let (r, next) = v.changes(&pos, 2).unwrap();
        if r.is_empty() {
            break;
        }
        parts.extend(r);
        pos = next;
    }
    assert_eq!(parts, all);
    // At least once: reading again from an earlier position repeats records with the
    // same keys.
    let again = v.changes(&all[1].position, 100).unwrap().0;
    assert_eq!(again.iter().map(|r| &r.key).collect::<Vec<_>>(), all[2..].iter().map(|r| &r.key).collect::<Vec<_>>());
    // A copy of the view with the same key reads the positions; another key does not.
    assert_eq!(mk([1; 32]).changes(&all[2].position, 100).unwrap().0, all[3..].to_vec());
    assert!(mk([2; 32]).changes(&all[2].position, 100).is_err());
    assert!(v.changes("cdc_garbage", 1).is_err());
}

/// A change record's `version` is a decimal string in JSON, whatever its size: the OpenAPI document
/// types it so, and a generated client fails on a number (OliviaDB/oliviadb#313).
#[test]
fn a_change_records_version_is_a_decimal_string() {
    for v in [0u64, 7, 1 << 60] {
        let r = ChangeRecord {
            key: "k".into(),
            position: "p".into(),
            collection: "C".into(),
            path: "C/1".into(),
            ty: "T".into(),
            op: ChangeOp::Insert,
            version: v,
            source_time: 1,
            before: None,
            after: None,
            layout: None,
            occurrence_unknown: false,
        };
        assert_eq!(serde_json::to_value(&r).unwrap()["version"], serde_json::json!(v.to_string()));
    }
}

/// A row rule never shows a row because its field is missing (docs/agent-data.md): under NE
/// a node of the guarded type without the field is hidden; a node above it, which has no
/// such field by design, is shown.
#[test]
fn ne_hides_a_guarded_node_without_the_field() {
    let src = source();
    src.put(2, vec![pe("DEPT", Some("D1"), 1), pe("EMP", Some("E3"), 1)], Some(&[("EID", "E3")]));
    let ne = vec![Predicate { attr: "EMP.LEVEL".into(), op: Op::Ne, values: vec!["1".into()] }];
    let v = AgentView::new(src, policy(ne, vec![], None), user(), None).unwrap();
    assert!(v.read("ORG/DEPT=D1", None, None, 10).is_ok());
    assert!(v.read("ORG/DEPT=D1/EMP=E1", None, None, 10).is_ok());
    assert!(v.read("ORG/DEPT=D1/EMP=E3", None, None, 10).is_err());
}
