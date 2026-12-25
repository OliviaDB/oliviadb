# SPDX-License-Identifier: Apache-2.0
# Profile `some`: its writes are of Tag only, so none of these type-checks (OliviaDB/oliviadb#355).
from oliviadb import v2
from some import ItemKey, ShopKey, TagDraft, TagPatch


def writes(t: v2.Txn, db: v2.Db, shop: ShopKey, item: ItemKey, draft: TagDraft, patch: TagPatch) -> None:
    t.insert(draft, shop, item)
    t.update(patch, shop, item)
    t.delete(shop, item)
    t.delete(shop)
    t.insert_auto(draft, ItemKey, shop)
    db.delete(shop, item)
