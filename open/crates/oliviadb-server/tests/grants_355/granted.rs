// SPDX-License-Identifier: Apache-2.0
// Profile `more`: it inserts, updates and deletes an Item and deletes a Shop with what is under it.
#![allow(unused)]
use grants_more::{Change, ItemDraft, ItemKey, ItemPatch, ShopKey};
use oliviadb::v2::db::{Db, Guards, Txn};

fn writes(t: &mut Txn, shop: ShopKey, item: ItemKey, draft: ItemDraft, patch: ItemPatch) {
    let g = Guards::default();
    t.insert(&draft, (&shop, &item)).unwrap();
    t.put(&draft, (&shop, &item), &g).unwrap();
    t.insert_auto(&draft, &ItemKey::TYPE, &[&shop]).unwrap();
    t.update(&patch, (&shop, &item), &g).unwrap();
    t.delete((&shop, &item), &g).unwrap();
    t.delete((&shop,), &g).unwrap();
}

fn main() {}
