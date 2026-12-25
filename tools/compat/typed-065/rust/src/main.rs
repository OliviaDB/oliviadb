// SPDX-License-Identifier: Apache-2.0
//! As typed.py, with the `oliviadb` crate and the generated crate.
use compat_compat::{NewShelf, Shelf, ShelfPatch};
use oliviadb::dsl::{Conn, Db};
use oliviadb::native::{Native, TlsOptions};
use oliviadb::Client;

fn env(k: &str) -> String {
    std::env::var(k).unwrap_or_default()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let http = env("MODE") == "typed-http";
    let conn = if http {
        let mut b = Client::builder([env("URL")]).api_key(&env("KEY"));
        if !env("CA").is_empty() {
            b = b.ca_file(env("CA"))?;
        }
        Conn::from(b.build()?)
    } else if env("CA").is_empty() {
        Conn::from(Native::connect_tcp(&env("NATIVE"), "token", &env("KEY"))?)
    } else {
        let tls = TlsOptions { ca_file: Some(env("CA").into()), ..Default::default() };
        Conn::from(Native::connect_tls(&env("NATIVE"), &tls, "token", &env("KEY"))?)
    };
    let db = Db::new(conn);
    let (a, b) = (format!("{}1", env("P")), format!("{}2", env("P")));
    db.insert(Shelf::all(), NewShelf { id: a.clone(), label: "a".into(), count: 1 }).send()?;
    db.insert(Shelf::all(), NewShelf { id: b.clone(), label: "b".into(), count: 2 }).send()?;
    assert_eq!(db.get(Shelf::key(&a)).send()?.count, 1);
    db.update(Shelf::key(&a), ShelfPatch::new().set_count(5)).send()?;
    assert_eq!(db.get(Shelf::key(&a)).send()?.count, 5);
    db.txn(|t| t.update_checked(Shelf::key(&a), |m| m.count += 1))?;
    assert_eq!(db.get(Shelf::key(&a)).send()?.count, 6);
    let ids: Vec<String> = db.list(Shelf::all()).send()?.nodes.into_iter().map(|n| n.id).collect();
    assert!(ids.contains(&a) && ids.contains(&b), "{ids:?}");
    db.delete(Shelf::key(&b)).send()?;
    assert!(db.get(Shelf::key(&b)).send().is_err(), "the deleted node is read");
    let (pa, pb) = (format!("Shelf/{a}"), format!("Shelf/{b}"));
    let mut seen: Vec<(String, String)> = vec![];
    let done = |seen: &[(String, String)]| seen.iter().any(|(op, p)| op == "delete" && p == &pb);
    if http {
        let mut from = "start".to_string();
        while !done(&seen) {
            let batch = db.watch(Shelf::any()).from(&from).limit(1000).send()?;
            assert!(!batch.changes.is_empty(), "the batches end before the delete");
            seen.extend(batch.changes.iter().map(|c| (format!("{:?}", c.op).to_lowercase(), c.path.clone())));
            from = batch.position;
        }
    } else {
        for c in db.watch(Shelf::any()).from("start").stream()? {
            let c = c?;
            seen.push((format!("{:?}", c.op).to_lowercase(), c.path.clone()));
            if done(&seen) {
                break;
            }
        }
    }
    let ops = |p: &str| seen.iter().filter(|x| x.1 == p).map(|x| x.0.clone()).collect::<Vec<_>>();
    assert_eq!(ops(&pa), ["insert", "replace", "replace"]);
    assert_eq!(ops(&pb), ["insert", "delete"]);
    println!("ok");
    Ok(())
}
