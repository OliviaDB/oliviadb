// SPDX-License-Identifier: Apache-2.0
// Must not type-check: `sum` takes an integer or decimal field, and `note` is a string (spec sdk-dsl 3.5).
use oliviadb::v2::db::Db;
use shop_lister_v2 as lister;

#[allow(dead_code)]
fn f(db: &Db) {
    let orders = lister::list_customer_orders(&lister::CustomerKey { id: "C1".into() });
    let _ = db.sum(&orders, lister::OrderFields::note());
}

fn main() {}
