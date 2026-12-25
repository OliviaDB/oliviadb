// SPDX-License-Identifier: Apache-2.0
// Profile `more`: it inserts, updates and deletes an Item and deletes a Shop with what is under it.
import { ItemDraft, ItemKey, ItemPatch, ShopKey } from "./more.ts";
import type { Txn2 } from "@olivia-db/client/v2";

export function writes(t: Txn2, shop: ReturnType<typeof ShopKey.at>, item: ReturnType<typeof ItemKey.at>, draft: ItemDraft, patch: ItemPatch) {
  t.insert(draft, ItemDraft.toFields, [shop, item]);
  t.put(draft, ItemDraft.toFields, [shop, item]);
  t.insertAuto(draft, ItemDraft.toFields, ItemKey, [shop]);
  t.update(patch, ItemPatch, [shop, item]);
  t.delete([shop, item]);
  t.delete([shop]);
}
