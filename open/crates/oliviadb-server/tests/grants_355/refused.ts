// SPDX-License-Identifier: Apache-2.0
// Profile `some`: its writes are of Tag only, so none of these type-checks (OliviaDB/oliviadb#355).
import { ItemKey, ShopKey, TagDraft, TagPatch } from "./some.ts";
import type { Txn2 } from "@olivia-db/client/v2";

export function writes(t: Txn2, shop: ReturnType<typeof ShopKey.at>, item: ReturnType<typeof ItemKey.at>, draft: TagDraft, patch: TagPatch) {
  t.insert(draft, TagDraft.toFields, [shop, item]);
  t.update(patch, TagPatch, [shop, item]);
  t.delete([shop, item]);
  t.delete([shop]);
  t.insertAuto(draft, TagDraft.toFields, ItemKey, [shop]);
}
