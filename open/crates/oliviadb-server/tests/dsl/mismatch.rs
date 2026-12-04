// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Code generated from a bank.olv whose Account balance has another scale under the same field
//! number (a change `schema plan` refuses) reads an account written under the schema the server
//! serves: the two layouts conflict on that field, so SchemaMismatch naming it and both types,
//! never a guess.
use bank_conflict::*;

fn main() {
    let key = std::env::var("OLIVIADB_KEY").unwrap();
    for db in [
        Db::new(oliviadb::Client::builder([std::env::var("OLIVIADB_URL").unwrap().as_str()]).api_key(&key).build().unwrap()),
        Db::new(oliviadb::native::Native::connect_tcp(&std::env::var("OLIVIADB_NATIVE_ADDR").unwrap(), "token", &key).unwrap()),
    ] {
        match db.get(Customer::key("C1").account("A1")).send() {
            Err(Error::SchemaMismatch(m)) => {
                for want in ["Customer/Account", "balance", "field 2", "decimal(18,2)", "decimal(18,3)"] {
                    assert!(m.contains(want), "{want} not in {m}");
                }
            }
            other => panic!("expected SchemaMismatch, got {other:?}"),
        }
        // A type whose layout did not change reads as before.
        assert_eq!(db.get(Customer::key("C1")).send().unwrap().name, "Ada Lovelace");
    }
    println!("dsl mismatch: SchemaMismatch naming the field over HTTP and the native protocol");
}
