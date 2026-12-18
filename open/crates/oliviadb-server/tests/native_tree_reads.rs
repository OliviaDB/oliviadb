// SPDX-License-Identifier: Apache-2.0
//! Tree reads of the native data plane (spec/native-protocol.md 4.8, issue 240): a subtree
//! to `depth` levels, the ancestors of a node, the number of nodes below it. Expected values
//! follow from the nodes inserted below and the schema's grants, counted by hand.

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema tr version 1
aggregate Org {
  key id: string(4)
  1 name: string(12)
  child Dept [id: string(4)] unique {
    1 name: string(12)
    child Team [id: string(4)] unique {
      1 name: string(12)
      2 vis: string(1)
      child Member [id: string(4)] unique { 1 name: string(12) }
    }
  }
}
profile all for service "svc" {
  get Org/{id}/**
  list Org
  list Org/{id}/Dept
  list Org/{id}/Dept/{d}/Team
  list Org/{id}/Dept/{d}/Team/{t}/Member
  insert Org
  delete Org/{id}/Dept/{d}
  insert Org/{id}/Dept
  insert Org/{id}/Dept/{d}/Team
  insert Org/{id}/Dept/{d}/Team/{t}/Member
}
"#;

fn seed(t: &T) {
    seed_with(t, "y");
}

fn seed_with(t: &T, south: &str) {
    let put = |p: &str, f: Value| {
        t.ok("POST", &format!("/v1/aggregates/{p}"), json!({"fields": f}));
    };
    put("Org/O1", json!({"name": "Acme"}));
    put("Org/O1/Dept/D1", json!({"name": "Sales"}));
    put("Org/O1/Dept/D2", json!({"name": "Ops"}));
    put("Org/O1/Dept/D1/Team/T1", json!({"name": "North", "vis": "y"}));
    put("Org/O1/Dept/D1/Team/T2", json!({"name": "South", "vis": south}));
    put("Org/O1/Dept/D2/Team/T3", json!({"name": "Depot", "vis": "y"}));
    put("Org/O1/Dept/D1/Team/T1/Member/M1", json!({"name": "Ann"}));
    put("Org/O1/Dept/D1/Team/T1/Member/M2", json!({"name": "Bob"}));
}

fn kids<'a>(v: &'a Value, ty: &str) -> Vec<&'a Value> {
    v["children"][ty].as_array().map(|a| a.iter().collect()).unwrap_or_default()
}

#[test]
fn a_tree_stops_depth_levels_below_the_node() {
    let t = T::with_schema("tree-depth", SCHEMA);
    seed(&t);
    let g = |q: &str| t.ok("GET", &format!("/v1/aggregates/Org/O1?tree=true{q}"), Value::Null);
    // depth=0: the node alone.
    let d0 = g("&depth=0");
    assert!(d0.get("children").is_none(), "{d0}");
    assert_eq!(d0["fields"]["name"], "Acme");
    // depth=1: the departments, without their teams.
    let d1 = g("&depth=1");
    let depts = kids(&d1, "Dept");
    assert_eq!(depts.len(), 2);
    assert!(depts.iter().all(|d| d.get("children").is_none()), "{d1}");
    // depth=2: teams, without members.
    let d2 = g("&depth=2");
    let teams = kids(kids(&d2, "Dept")[0], "Team");
    assert_eq!(teams.len(), 2);
    assert!(teams.iter().all(|x| x.get("children").is_none()), "{d2}");
    // depth=3 and no depth: the whole subtree, the same answer.
    let d3 = g("&depth=3");
    assert_eq!(kids(kids(kids(&d3, "Dept")[0], "Team")[0], "Member").len(), 2);
    assert_eq!(d3, g(""));
    // From a node below the root the levels count from that node.
    let from_d1 = t.ok("GET", "/v1/aggregates/Org/O1/Dept/D1?tree=true&depth=1", Value::Null);
    assert_eq!(kids(&from_d1, "Team").len(), 2);
    assert!(kids(&from_d1, "Team").iter().all(|x| x.get("children").is_none()), "{from_d1}");
    // depth composes with each.
    let each = g("&depth=2&each=1");
    assert_eq!(kids(&each, "Dept").len(), 1);
    assert_eq!(each["next"], json!({"Org/O1/Dept": "D1", "Org/O1/Dept/D1/Team": "T1"}));
    // Refusals.
    for (q, why) in
        [("depth=1", "needs tree=true"), ("tree=true&depth=-1", "negative"), ("tree=true&depth=1001", "above the limit"), ("tree=true&depth=x", "not a number")]
    {
        let e = t.run("GET", &format!("/v1/aggregates/Org/O1?{q}"), Value::Null).unwrap_err();
        assert_eq!(e.status, 400, "{q}: {why}: {}", e.detail);
        assert!(e.detail.contains("depth"), "{q}: {}", e.detail);
    }
    // batchGet takes it as well.
    let b = t.ok("POST", "/v1/aggregates:batchGet", json!({"paths": ["Org/O1"], "tree": true, "depth": 1}));
    assert!(kids(&b["results"][0]["node"], "Dept").iter().all(|d| d.get("children").is_none()), "{b}");
}

#[test]
fn the_ancestors_of_a_node_come_root_first() {
    let t = T::with_schema("tree-anc", SCHEMA);
    seed(&t);
    let a = t.ok("GET", "/v1/aggregates/Org/O1/Dept/D1/Team/T1/Member/M2?ancestors=true", Value::Null);
    let paths: Vec<&str> = a["ancestors"].as_array().unwrap().iter().map(|n| n["path"].as_str().unwrap()).collect();
    assert_eq!(paths, ["Org/O1", "Org/O1/Dept/D1", "Org/O1/Dept/D1/Team/T1"]);
    let names: Vec<&str> = a["ancestors"].as_array().unwrap().iter().map(|n| n["fields"]["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Acme", "Sales", "North"]);
    assert_eq!(a["path"], "Org/O1/Dept/D1/Team/T1/Member/M2");
    // A root has none.
    let r = t.ok("GET", "/v1/aggregates/Org/O1?ancestors=true", Value::Null);
    assert_eq!(r["ancestors"], json!([]));
    // A node that is not there is not found, as a plain read says.
    assert_eq!(t.run("GET", "/v1/aggregates/Org/O1/Dept/D9/Team/T1?ancestors=true", Value::Null).unwrap_err().status, 404);
    // Not for a listing, and not with the other shapes.
    for q in
        ["/v1/aggregates/Org/O1/Dept?ancestors=true", "/v1/aggregates/Org/O1?ancestors=true&tree=true", "/v1/aggregates/Org/O1?ancestors=true&descendants=true"]
    {
        assert_eq!(t.run("GET", q, Value::Null).unwrap_err().status, 422, "{q}");
    }
}

#[test]
fn an_ancestor_the_profile_may_not_read_is_named_without_its_fields() {
    // The profile reads departments and below, not the organisation: the organisation's path,
    // type and key are in every path the caller holds, its fields are not shown.
    let schema = SCHEMA.replace("get Org/{id}/**", "get Org/{id}/Dept/{d}/**");
    let t = T::with_schema("tree-anc-grant", &schema);
    seed(&t);
    let a = t.ok("GET", "/v1/aggregates/Org/O1/Dept/D1/Team/T1?ancestors=true", Value::Null);
    let org = &a["ancestors"][0];
    assert_eq!((org["path"].as_str(), org["type"].as_str(), org["key"].clone()), (Some("Org/O1"), Some("Org"), json!({"id": "O1"})));
    assert!(org.get("fields").is_none(), "{org}");
    assert_eq!(a["ancestors"][1]["fields"]["name"], "Sales");
}

#[test]
fn descendants_are_counted_in_all_and_by_type() {
    let t = T::with_schema("tree-count", SCHEMA);
    seed(&t);
    let c = t.ok("GET", "/v1/aggregates/Org/O1?descendants=true", Value::Null);
    assert_eq!((c["count"].clone(), c["complete"].clone()), (json!(7), json!(true)));
    assert_eq!(c["by_type"], json!({"Dept": 2, "Member": 2, "Team": 3}));
    let d1 = t.ok("GET", "/v1/aggregates/Org/O1/Dept/D1?descendants=true", Value::Null);
    assert_eq!((d1["count"].clone(), d1["by_type"].clone()), (json!(4), json!({"Member": 2, "Team": 2})));
    // A leaf has none.
    let m = t.ok("GET", "/v1/aggregates/Org/O1/Dept/D1/Team/T1/Member/M1?descendants=true", Value::Null);
    assert_eq!((m["count"].clone(), m["by_type"].clone()), (json!(0), json!({})));
    // A count follows the tree: the same nodes as a full read shows.
    let tree = t.ok("GET", "/v1/aggregates/Org/O1?tree=true", Value::Null);
    fn n(v: &Value) -> usize {
        v["children"].as_object().map_or(0, |m| m.values().flat_map(|l| l.as_array().unwrap()).map(|c| 1 + n(c)).sum())
    }
    assert_eq!(n(&tree), 7);
    // Writes change it at once.
    t.ok("DELETE", "/v1/aggregates/Org/O1/Dept/D2", Value::Null);
    assert_eq!(t.ok("GET", "/v1/aggregates/Org/O1?descendants=true", Value::Null)["count"], 5);
    assert_eq!(t.run("GET", "/v1/aggregates/Org/O1/Dept?descendants=true", Value::Null).unwrap_err().status, 422);
}

#[test]
fn descendants_leave_out_what_the_profile_may_not_see() {
    // The reader has no listing of members, and a row rule hides team T2 (and whatever is
    // under it); the writer sees all and seeds.
    let schema = format!(
        "{SCHEMA}profile rd for service \"rd\" {{\n  get Org/{{id}}\n  get Org/{{id}}/Dept/{{d}}\n  get Org/{{id}}/Dept/{{d}}/Team/{{t}}\n  list Org/{{id}}/Dept\n  list Org/{{id}}/Dept/{{d}}/Team\n  rows Org/Dept/Team where vis = \"y\"\n}}\n"
    );
    let mut t = T::with_schema("tree-count-grant", &schema);
    seed_with(&t, "n");
    t.caller.identity.principal = "rd".into();
    let c = t.ok("GET", "/v1/aggregates/Org/O1?descendants=true", Value::Null);
    assert_eq!(c["by_type"], json!({"Dept": 2, "Team": 2}), "{c}");
    assert_eq!(c["count"], 4);
    // The same nodes as the tree read shows.
    let tree = t.ok("GET", "/v1/aggregates/Org/O1?tree=true", Value::Null);
    let names: Vec<&str> = kids(&tree, "Dept").iter().flat_map(|d| kids(d, "Team")).map(|x| x["fields"]["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["North", "Depot"]);
}
