// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! What a generated client offers, worked out from the schema language's example
//! (`spec/schema/examples/bank.olv`) by hand: one method per grant (a proposal none),
//! the fields each profile shows (`fields(...)`, `except`, masks and `pii masked` turning
//! values into strings, variant fields optional), updates limited to the granted fields.
//! The typed code generated from it is built and run against a server in
//! `open/crates/oliviadb-server/tests/codegen_*.rs`.

use oliviadb_schema::codegen::dsl::{DslOptions, generate};
use oliviadb_schema::codegen::{Api, Kind, Lang, Scalar, model};

fn bank() -> oliviadb_schema::Schema {
    oliviadb_schema::load(include_str!("../../../../spec/schema/examples/bank.olv")).unwrap()
}

fn names(api: &Api) -> Vec<String> {
    api.methods.iter().map(|m| m.words.join("_")).collect()
}

fn read<'a>(api: &'a Api, tpath: &str) -> Vec<(&'a str, &'a Scalar, bool)> {
    let n = api.nodes.iter().find(|n| n.tpath == tpath).unwrap();
    n.read.as_ref().unwrap().iter().map(|f| (f.name.as_str(), &f.ty, f.required)).collect()
}

#[test]
fn teller() {
    let api = model(&bank(), "teller").unwrap();
    assert_eq!(
        names(&api),
        ["get_customer", "list_customer_account", "range_customer_account_txn", "update_customer_account", "insert_customer_note", "lookup_card_by_pan"]
    );
    assert!(api.skipped.is_empty());
    // get Customer/{id} fields(name, branch, kind): nothing masked is shown; kind an enum.
    let c = read(&api, "Customer");
    assert_eq!(c.iter().map(|x| (x.0, x.2)).collect::<Vec<_>>(), [("name", true), ("branch", true), ("kind", true)]);
    assert!(matches!(c[2].1, Scalar::Enum(i) if api.enums[*i].members == ["retail", "corporate"]));
    // The listing shows every field of Account; the range every field of Txn; seq is int32.
    assert_eq!(read(&api, "Customer/Account").iter().map(|x| x.0).collect::<Vec<_>>(), ["currency", "balance", "status"]);
    assert_eq!(read(&api, "Customer/Account/Txn").iter().map(|x| x.0).collect::<Vec<_>>(), ["amount", "merchant", "note"]);
    let txn = api.nodes.iter().find(|n| n.tpath == "Customer/Account/Txn").unwrap();
    assert!(txn.twin, "duplicate keys");
    assert_eq!(
        txn.key.iter().map(|k| (k.name.as_str(), k.ty.clone())).collect::<Vec<_>>(),
        [("posted", Scalar::Str), ("seq", Scalar::Small { bits: 32, signed: true })]
    );
    // update ... fields(status): the patch has status alone.
    let acct = api.nodes.iter().find(|n| n.tpath == "Customer/Account").unwrap();
    assert_eq!(acct.patch.as_ref().unwrap().iter().map(|f| (f.name.as_str(), f.required)).collect::<Vec<_>>(), [("status", false)]);
    // insert Customer/{id}/Note: the new note's one field; Note is never read.
    let note = api.nodes.iter().find(|n| n.tpath == "Customer/Note").unwrap();
    assert!(note.read.is_none() && note.twin && note.key.is_empty());
    assert_eq!(note.new.as_ref().unwrap().iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["text"]);
    // range ... limit 100; lookup through card_by_pan with the root as get shows it.
    assert!(api.methods.iter().any(|m| matches!(m.kind, Kind::List { limit: Some(100), as_of: false, .. })));
    assert!(api.methods.iter().any(|m| matches!(&m.kind, Kind::Lookup { index, parts, root: Some(_) } if index == "card_by_pan" && parts.len() == 1)));
}

#[test]
fn kyc_agent() {
    let api = model(&bank(), "kyc_agent").unwrap();
    assert_eq!(names(&api), ["get_customer_tree", "search_customer", "watch_customer_account"]);
    assert_eq!(api.skipped.len(), 1, "propose insert is no method");
    // pii masked: name, tax_id (also masked by token) and birth_date are strings; the
    // variant's fields optional.
    let c = read(&api, "Customer");
    let want = [
        ("name", Scalar::Str, true),
        ("tax_id", Scalar::Str, true),
        ("branch", Scalar::Str, true),
        ("birth_date", Scalar::Str, false),
        ("reg_no", Scalar::Str, false),
    ];
    for (n, t, r) in want {
        let f = c.iter().find(|x| x.0 == n).unwrap();
        assert_eq!((f.1, f.2), (&t, r), "{n}");
    }
    // except Customer/Account/Txn.note: in the tree, in search hits and in changes.
    assert_eq!(read(&api, "Customer/Account/Txn").iter().map(|x| x.0).collect::<Vec<_>>(), ["amount", "merchant"]);
    // The tree: every child type; the search hits: every type of the aggregate; the
    // changes: Account and what is under it.
    let root = api.nodes.iter().find(|n| n.tpath == "Customer").unwrap();
    assert_eq!(root.tree.as_ref().unwrap().iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["Account", "Card", "Note"]);
    let union = |name: &str| api.unions.iter().find(|u| u.name == name).unwrap().nodes.iter().map(|n| api.nodes[*n].tpath.clone()).collect::<Vec<_>>();
    assert_eq!(union("SearchCustomerHit"), ["Customer", "Customer/Account", "Customer/Account/Txn", "Customer/Card", "Customer/Note"]);
    assert_eq!(union("WatchCustomerAccountChange"), ["Customer/Account", "Customer/Account/Txn"]);
    // as_of allowed: the read takes a version; search within the grant's 4000 tokens.
    assert!(matches!(api.methods[0].kind, Kind::Get { tree: true, as_of: true, .. }));
    assert!(matches!(api.methods[1].kind, Kind::Search { budget: Some(4000), .. }));
    // No language offers the proposal: no collection of the profile may be inserted into.
    let opts = DslOptions { profile: Some("kyc_agent".into()), ..Default::default() };
    for (lang, grant) in [(Lang::Rust, "impl CanInsert"), (Lang::Ts, "[INSERT]"), (Lang::Python, "_d.Insertable"), (Lang::Java, "CanInsert")] {
        let text: String = generate(&bank(), lang, &opts).unwrap().into_iter().map(|(_, t)| t).collect();
        assert!(!text.contains(grant), "{lang:?}");
    }
    // Under teller, notes may be inserted (the same check is not vacuous).
    let teller = DslOptions { profile: Some("teller".into()), ..Default::default() };
    for (lang, grant) in [(Lang::Rust, "impl CanInsert for NoteColl"), (Lang::Ts, "[INSERT]"), (Lang::Python, "_d.Insertable[Note"), (Lang::Java, "CanInsert")]
    {
        let text: String = generate(&bank(), lang, &teller).unwrap().into_iter().map(|(_, t)| t).collect();
        assert!(text.contains(grant), "{lang:?}");
    }
}

#[test]
fn refusals() {
    let e = model(&bank(), "nobody").unwrap_err();
    assert!(e.contains("no profile nobody") && e.contains("teller"), "{e}");
}
