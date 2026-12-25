// SPDX-License-Identifier: Apache-2.0
//! Optional fields in the generated Rust code (`spec/sdk-dsl.md` 2): `Option<T>` in the model and
//! in the new-node type, `set_x` and `clear_x` in the patch, over HTTP and over the native
//! protocol (rows with presence bits). Expected values are worked out by hand from the writes.
use people::*;

fn run(db: &Db, id: &str) {
    // An insert leaves the optional fields it does not give absent.
    db.insert(Person::all(), NewPerson { id: id.into(), name: "Ann".into(), phone: Some("555".into()), note: None, age: None, tier: None }).send().unwrap();
    let p: Person = db.get(Person::key(id)).send().unwrap();
    assert_eq!((p.phone.as_deref(), p.note.clone(), p.age, p.tier), (Some("555"), None, None, None));
    // set: a value; an empty string and a zero are values, not absent.
    db.update(Person::key(id), PersonPatch::new().set_note("".into()).set_age(0)).send().unwrap();
    let p = db.get(Person::key(id)).send().unwrap();
    assert_eq!((p.note.as_deref(), p.age, p.phone.as_deref()), (Some(""), Some(0), Some("555")));
    // clear: absent again; the fields the patch does not name keep their values.
    db.update(Person::key(id), PersonPatch::new().clear_note().clear_age().set_tier(PersonTier::Gold)).send().unwrap();
    let p = db.get(Person::key(id)).send().unwrap();
    assert_eq!((p.note.clone(), p.age, p.phone.as_deref(), p.tier), (None, None, Some("555"), Some(PersonTier::Gold)));
    db.update(Person::key(id), PersonPatch::new().clear_phone().clear_tier()).send().unwrap();
    let p = db.get(Person::key(id)).send().unwrap();
    assert_eq!((p.phone, p.tier, p.name.as_str()), (None, None, "Ann"));
    // Issue 256: a put of a node that exists writes the whole node: an optional field given as
    // `None` is cleared (it was kept, as the field was left out of the body).
    db.update(Person::key(id), PersonPatch::new().set_phone("777".into()).set_note("keep?".into()).set_age(9)).send().unwrap();
    let w = db.put(Person::all(), NewPerson { id: id.into(), name: "Ann2".into(), phone: None, note: Some("n".into()), age: None, tier: None }).send().unwrap();
    assert_eq!(w.op(), Some("update"));
    let p = db.get(Person::key(id)).send().unwrap();
    assert_eq!((p.name.as_str(), p.phone, p.note.as_deref(), p.age, p.tier), ("Ann2", None, Some("n"), None, None));
}

fn main() {
    let url = std::env::var("OLIVIADB_URL").unwrap();
    let native = std::env::var("OLIVIADB_NATIVE_ADDR").unwrap();
    let key = std::env::var("OLIVIADB_KEY").unwrap();
    let http = Db::new(oliviadb::Client::builder([url.as_str()]).api_key(&key).build().unwrap());
    let rows = Db::new(oliviadb::native::Native::connect_tcp(&native, "token", &key).unwrap());
    run(&http, "H1");
    run(&rows, "N1");
    // Both transports read the same nodes alike.
    assert_eq!(http.get(Person::key("N1")).send().unwrap(), rows.get(Person::key("N1")).send().unwrap());
    // OliviaDB/oliviadb#280: a typed null in conditions (spec/schema.md 3). H1 and N1 have no
    // phone after `run`; P1 has one.
    http.insert(Person::all(), NewPerson { id: "P1".into(), name: "Bo".into(), phone: Some("1".into()), note: None, age: None, tier: None }).send().unwrap();
    for db in [&http, &rows] {
        let ids = |w: PersonWhere| db.list(Person::all()).where_(w).send().unwrap().nodes.into_iter().map(|p| p.id).collect::<Vec<_>>();
        assert_eq!(ids(PersonWhere::default().phone_is_none()), ["H1", "N1"]);
        assert_eq!(ids(PersonWhere::default().phone_is_some()), ["P1"]);
        db.txn(|t| {
            t.check(Person::key("H1"), |w| w.phone_is_none())?;
            t.check(Person::key("P1"), |w| w.phone_is_some())
        })
        .unwrap();
        for (who, absent) in [("P1", true), ("H1", false)] {
            let e = db.txn(|t| t.check(Person::key(who), |w| if absent { w.phone_is_none() } else { w.phone_is_some() })).unwrap_err();
            assert!(e.to_string().contains("412"), "{e}");
        }
    }
    // OliviaDB/oliviadb#352: a note has no key; the identity of a note read or inserted names it, whatever
    // is inserted before it since, where a position would name another note.
    for (db, id) in [(&http, "H1"), (&rows, "N1")] {
        let notes = || Person::key(id).notes();
        let first = db.insert(notes(), NewNote { text: "a".into() }).send().unwrap().twin_id().unwrap();
        db.insert(notes(), NewNote { text: "b".into() }).send().unwrap();
        db.insert(notes(), NewNote { text: "z".into() }).position(Position::before_twin(&first).unwrap()).send().unwrap();
        let read = db.list(notes()).send().unwrap().nodes;
        assert_eq!(read.iter().map(|n| n.text.as_str()).collect::<Vec<_>>(), ["z", "a", "b"]);
        assert_eq!(read[1].twin_id().as_ref(), Some(&first));
        db.delete(Person::key(id).note(&first)).send().unwrap();
        assert_eq!(db.list(notes()).send().unwrap().nodes.into_iter().map(|n| n.text).collect::<Vec<_>>(), ["z", "b"]);
    }
    println!("dsl optional: all tasks passed over HTTP and the native protocol");
}
