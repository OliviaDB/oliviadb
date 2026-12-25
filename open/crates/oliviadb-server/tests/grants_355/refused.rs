// SPDX-License-Identifier: Apache-2.0
// Profile `some`: its writes are of Tag only, so none of these compiles (OliviaDB/oliviadb#355).
#![allow(unused)]
use grants_some::{ItemKey, ShopKey, TagDraft, TagPatch};
use oliviadb::v2::db::{Guards, Txn};

fn insert(t: &mut Txn, shop: ShopKey, item: ItemKey, draft: TagDraft) {
    t.insert(&draft, (&shop, &item));
}

fn update(t: &mut Txn, shop: ShopKey, item: ItemKey, patch: TagPatch) {
    t.update(&patch, (&shop, &item), &Guards::default());
}

fn delete(t: &mut Txn, shop: ShopKey, item: ItemKey) {
    t.delete((&shop, &item), &Guards::default());
}

fn delete_tree(t: &mut Txn, shop: ShopKey) {
    t.delete((&shop,), &Guards::default());
}

fn main() {}
