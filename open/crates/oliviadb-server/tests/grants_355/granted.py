# SPDX-License-Identifier: Apache-2.0
# Profile `more`: it inserts, updates and deletes an Item and deletes a Shop with what is under it.
from more import ItemDraft, ItemKey, ItemPatch, ShopKey
from oliviadb import v2


def writes(t: v2.Txn, db: v2.Db, shop: ShopKey, item: ItemKey, draft: ItemDraft, patch: ItemPatch) -> None:
    t.insert(draft, shop, item)
    t.put(draft, shop, item)
    t.insert_auto(draft, ItemKey, shop)
    t.update(patch, shop, item)
    t.delete(shop, item)
    t.delete(shop)
    db.delete(shop, item)
