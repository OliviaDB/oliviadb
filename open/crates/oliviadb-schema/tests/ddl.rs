// SPDX-License-Identifier: Apache-2.0
//! The relational DDL importer (OliviaDB/oliviadb#182). The expected shapes follow from the rules
//! the importer documents (docs/guide-relational.md, "Convert the DDL"): owner foreign keys make
//! children, other single-column foreign keys make refs, NOT NULL decides optional, what cannot be
//! carried is listed as refused. The proposals must pass `schema check`.

use oliviadb_schema::ddl::{Options, import};
use oliviadb_schema::ir::{OnDelete, Type};
use oliviadb_schema::load;

const SHOP: &str = "
CREATE TABLE product  (sku TEXT PRIMARY KEY, title TEXT NOT NULL, price NUMERIC NOT NULL);
CREATE TABLE customer (id INTEGER PRIMARY KEY, name TEXT NOT NULL, email TEXT UNIQUE NOT NULL, phone TEXT);
CREATE TABLE orders   (customer_id INTEGER NOT NULL REFERENCES customer(id), no INTEGER NOT NULL,
                       placed TEXT NOT NULL, status TEXT NOT NULL CHECK (status IN ('O', 'S')), total NUMERIC NOT NULL,
                       PRIMARY KEY (customer_id, no));
CREATE TABLE order_line (customer_id INTEGER NOT NULL, no INTEGER NOT NULL, line INTEGER NOT NULL,
                       sku TEXT NOT NULL REFERENCES product(sku) ON DELETE CASCADE, quantity INTEGER NOT NULL, price NUMERIC NOT NULL,
                       PRIMARY KEY (customer_id, no, line),
                       FOREIGN KEY (customer_id, no) REFERENCES orders(customer_id, no));
CREATE TABLE wishlist (customer_id INTEGER NOT NULL REFERENCES customer(id), sku TEXT NOT NULL REFERENCES product(sku),
                       added TEXT NOT NULL, PRIMARY KEY (customer_id, sku));
INSERT INTO product VALUES ('TEA-1', 'Green tea', '4.50');
";

fn shop() -> oliviadb_schema::ddl::Imported {
    import(SHOP, &Options { name: Some("shop".into()), numeric: Some((18, 2)) }).unwrap()
}

#[test]
fn foreign_keys_that_cover_the_key_make_children_and_the_rest_refs() {
    let r = shop();
    assert!(r.refused.is_empty(), "{:?}", r.refused);
    let sc = load(&r.olv).unwrap_or_else(|e| panic!("{e:?}\n{}", r.olv));
    assert_eq!(sc.aggregates.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Product", "Customer"]);
    let c = sc.aggregate("Customer").unwrap();
    assert_eq!(c.root.key.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(), ["id"]);
    // orders is a child of customer keyed by `no`; order_line a child of orders keyed by `line`.
    let o = c.root.children.iter().find(|n| n.name == "Orders").unwrap();
    assert_eq!(o.key.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(), ["no"]);
    assert!(o.fields.iter().all(|f| f.name != "customer_id"), "the owner column is the parent's key");
    let l = &o.children[0];
    assert_eq!((l.name.as_str(), l.key[0].name.as_str()), ("OrderLine", "line"));
    // order_line.sku is a ref to Product, cascade as the DDL says; the wishlist is a child of
    // the customer whose key part sku stays a plain key part.
    let sku = l.fields.iter().find(|f| f.name == "sku").unwrap();
    assert_eq!(sku.ty, Type::Ref { target: "Product".into(), on_delete: OnDelete::Cascade, on_erase: oliviadb_schema::ir::OnErase::Keep, by: None });
    assert!(!sku.optional);
    let w = c.root.children.iter().find(|n| n.name == "Wishlist").unwrap();
    assert_eq!(w.key[0].name, "sku");
    assert!(r.notes.iter().any(|n| n.contains("wishlist") && n.contains("ref cannot be a key part")), "{:?}", r.notes);
    // NULL: phone is optional, name is not; the CHECK is an enum; NUMERIC took --numeric.
    let phone = c.root.fields.iter().find(|f| f.name == "phone").unwrap();
    assert!(phone.optional);
    assert!(!c.root.fields.iter().find(|f| f.name == "name").unwrap().optional);
    let status = o.fields.iter().find(|f| f.name == "status").unwrap();
    assert!(matches!(&status.ty, Type::Enum(v) if v.len() == 2 && v[0].value == "O"), "{:?}", status.ty);
    assert_eq!(o.fields.iter().find(|f| f.name == "total").unwrap().ty, Type::Decimal { precision: 18, scale: 2 });
    // UNIQUE NOT NULL on email is a unique index; the INSERT is a note.
    assert!(sc.indexes.iter().any(|i| i.unique && i.on == "Customer" && i.parts[0].field == "email"));
    assert!(r.notes.iter().any(|n| n.contains("INSERT/COPY") && n.contains("oliviadb import")));
    // The text round trips.
    assert_eq!(load(&oliviadb_schema::fmt::format(&sc)).unwrap(), sc);
}

#[test]
fn what_cannot_be_carried_is_refused_and_listed() {
    let ddl = "
CREATE TABLE a (id INTEGER PRIMARY KEY, price NUMERIC NOT NULL, mail TEXT UNIQUE, n INTEGER CHECK (n > 0), at TIME NOT NULL);
CREATE TABLE nokey (x INTEGER);
CREATE VIEW v AS SELECT 1;
CREATE INDEX a_by_n ON a (n) WHERE n > 5;
";
    let r = import(ddl, &Options::default()).unwrap();
    let all = r.refused.join("\n");
    for want in
        ["NUMERIC without precision", "UNIQUE (mail)", "nullable", "CHECK (n > 0)", "TIME", "table nokey: no primary key", "CREATE VIEW", "partial index"]
    {
        assert!(all.contains(want) || all.to_lowercase().contains(&want.to_lowercase()), "{want} missing from\n{all}");
    }
    // The refusals are in the text, so that the draft cannot be deployed unread.
    assert!(r.olv.contains("// refused:"), "{}", r.olv);
    // Without refusals none is listed.
    assert!(import("CREATE TABLE t (id INTEGER PRIMARY KEY, name VARCHAR(20) NOT NULL);", &Options::default()).unwrap().refused.is_empty());
}

#[test]
fn alter_table_keys_and_quoted_names_are_read() {
    let ddl = r#"
CREATE TABLE "Party" (id varchar(8) NOT NULL, name text NOT NULL);
CREATE TABLE doc (id integer NOT NULL, party_id varchar(8), body text);
ALTER TABLE ONLY "Party" ADD CONSTRAINT party_pkey PRIMARY KEY (id);
ALTER TABLE ONLY doc ADD CONSTRAINT doc_pkey PRIMARY KEY (id);
ALTER TABLE ONLY doc ADD CONSTRAINT doc_party FOREIGN KEY (party_id) REFERENCES "Party"(id) ON DELETE SET NULL;
"#;
    let r = import(ddl, &Options::default()).unwrap();
    assert!(r.refused.is_empty(), "{:?}", r.refused);
    let sc = load(&r.olv).unwrap_or_else(|e| panic!("{e:?}\n{}", r.olv));
    let f = sc.aggregate("Doc").unwrap().root.fields.iter().find(|f| f.name == "party_id").unwrap();
    assert!(f.optional);
    assert!(matches!(&f.ty, Type::Ref { target, on_delete: OnDelete::Keep, .. } if target == "Party"), "{:?}", f.ty);
}

/// `restrict` here refuses although a cascade would remove the referring row (spec/schema.md
/// 4.20), which `NO ACTION` allows: the draft says so where the tables allow that shape, and only
/// there.
#[test]
fn a_restrict_that_a_cascade_reaches_is_noted() {
    let ddl = |account: &str, payer: &str| {
        format!(
            "CREATE TABLE customer (id INTEGER PRIMARY KEY);\n\
             CREATE TABLE account (id INTEGER PRIMARY KEY, owner_id INTEGER NOT NULL REFERENCES customer(id) ON DELETE CASCADE);\n\
             CREATE TABLE payment (id INTEGER PRIMARY KEY, customer_id INTEGER NOT NULL REFERENCES customer(id) {payer},\n  \
             account_id INTEGER NOT NULL REFERENCES account(id) {account});\n"
        )
    };
    let noted = |sql: String| -> Vec<String> {
        let notes = oliviadb_schema::ddl::import(&sql, &Default::default()).unwrap().notes;
        notes.into_iter().filter(|n| n.contains("by a cascade")).collect()
    };
    for (rule, shown) in [("", "NO ACTION"), ("ON DELETE NO ACTION", "NO ACTION"), ("ON DELETE RESTRICT", "RESTRICT")] {
        let n = noted(ddl(rule, "ON DELETE CASCADE"));
        assert_eq!(n.len(), 1, "{rule}: {n:?}");
        assert!(n[0].starts_with(&format!("column payment.account_id: ON DELETE {shown} ")) && n[0].contains("from customer"), "{}", n[0]);
    }
    assert!(noted(ddl("ON DELETE CASCADE", "ON DELETE CASCADE")).is_empty());
    // No cascade reaches the payment: nothing to warn about.
    assert!(noted(ddl("", "")).is_empty());
}

/// PostgreSQL 17 Documentation, Section 5.5.5 "Foreign Keys"
/// (https://www.postgresql.org/docs/current/ddl-constraints.html#DDL-CONSTRAINTS-FK):
/// both `ON DELETE RESTRICT` and `ON DELETE NO ACTION` (the default when `ON DELETE` is omitted)
/// refuse deleting a referenced parent row while child rows exist. Turning such a table into a
/// contained `child` deletes children with the parent, so `import-ddl` must emit a note saying
/// what changes and how to keep the refusal (OliviaDB/oliviadb#880).
#[test]
fn owning_restrict_and_no_action_foreign_keys_are_noted() {
    let ddl = |on_delete: &str| {
        format!(
            "CREATE TABLE customer (id INTEGER PRIMARY KEY, name TEXT NOT NULL);\n\
             CREATE TABLE orders (customer_id INTEGER NOT NULL REFERENCES customer(id) {on_delete}, no INTEGER NOT NULL, PRIMARY KEY (customer_id, no));\n"
        )
    };
    for (clause, label) in [("ON DELETE RESTRICT", "ON DELETE RESTRICT"), ("ON DELETE NO ACTION", "ON DELETE NO ACTION"), ("", "default NO ACTION")] {
        let r = import(&ddl(clause), &Options::default()).unwrap();
        assert!(r.refused.is_empty(), "{clause}: {:?}", r.refused);
        let hit = r.notes.iter().find(|n| n.contains("table orders (customer_id)") && n.contains(label));
        let note = hit.unwrap_or_else(|| panic!("{clause}: missing owning-FK note in {:?}", r.notes));
        assert!(note.contains("deletes its Orders children"), "{note}");
        assert!(note.contains("ref Customer on delete restrict"), "{note}");
        assert!(note.contains("on delete restrict"), "{note}");
        assert!(r.olv.contains(&format!("// note: {note}")), "{}", r.olv);
    }
    // ON DELETE CASCADE already deletes children with the parent: no note for it.
    let cascade = import(&ddl("ON DELETE CASCADE"), &Options::default()).unwrap();
    assert!(!cascade.notes.iter().any(|n| n.contains("table orders (customer_id)")), "{:?}", cascade.notes);
}

/// What a note of the import writes as code is schema language that `schema check` takes, or a
/// word of it (OliviaDB/oliviadb#880: a note proposed syntax that does not exist). A new note
/// with a new piece of code needs its line here.
#[test]
fn what_the_notes_propose_is_accepted_by_schema_check() {
    let refs = |rule: &str| {
        format!(
            "schema s version 1\naggregate Customer {{\n  key id: int32\n  1 name: string(20)\n}}\naggregate Orders {{\n  key no: int32\n  1 owner: ref Customer {rule}\n}}\n"
        )
    };
    let proposed: &[(&str, String)] = &[
        ("on delete restrict", refs("on delete restrict")),
        ("ref Customer on delete restrict", refs("on delete restrict")),
        ("on delete keep", refs("on delete keep")),
        ("cascade", refs("on delete cascade")),
        ("keep", refs("on delete keep")),
        ("child", "schema s version 1\naggregate C {\n  key id: int32\n  child O [no: int32] unique {\n    1 n: int32\n  }\n}\n".into()),
        (
            "auto per_parent",
            "schema s version 1\naggregate C {\n  key id: int32\n  child O [no: int64 auto per_parent] unique {\n    1 n: int32\n  }\n}\n".into(),
        ),
    ];
    // Every shape of DDL that makes a note or a refusal with code in it.
    let ddl = "CREATE TABLE customer (id INTEGER PRIMARY KEY, name TEXT NOT NULL);\n\
        CREATE TABLE orders (customer_id INTEGER NOT NULL REFERENCES customer(id), no SERIAL, PRIMARY KEY (customer_id, no));\n\
        CREATE TABLE region (id INTEGER PRIMARY KEY);\n\
        CREATE TABLE shop (id INTEGER PRIMARY KEY, a INTEGER REFERENCES region(id) ON DELETE SET NULL, b INTEGER REFERENCES region(id) ON DELETE SET DEFAULT);\n\
        CREATE TABLE line (customer_id INTEGER NOT NULL REFERENCES customer(id) ON DELETE CASCADE, no INTEGER NOT NULL, region_id INTEGER REFERENCES region(id) ON DELETE RESTRICT, PRIMARY KEY (customer_id, no));\n";
    let r = import(ddl, &Options::default()).unwrap();
    let mut seen = 0;
    for text in r.notes.iter().chain(&r.refused) {
        assert!(!text.contains("proposed:"), "{text}");
        for code in text.split('`').skip(1).step_by(2) {
            let (_, schema) = proposed.iter().find(|(c, _)| *c == code).unwrap_or_else(|| panic!("`{code}` is not checked: {text}"));
            oliviadb_schema::load(schema).unwrap_or_else(|e| panic!("`{code}`: {e:?}"));
            seen += 1;
        }
    }
    assert!(seen >= 5, "{:?} {:?}", r.notes, r.refused);
}
