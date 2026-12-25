// SPDX-License-Identifier: Apache-2.0
// Profile `more`: it inserts, updates and deletes an Item and deletes a Shop with what is under it.
import com.oliviadb.client.v2.Guards;
import com.oliviadb.client.v2.Keys;
import com.oliviadb.client.v2.Txn;
import com.oliviadb.gen.grants.more.v2.GrantsMoreV2.ItemDraft;
import com.oliviadb.gen.grants.more.v2.GrantsMoreV2.ItemKey;
import com.oliviadb.gen.grants.more.v2.GrantsMoreV2.ItemPatch;
import com.oliviadb.gen.grants.more.v2.GrantsMoreV2.ShopKey;
import java.util.List;

public class Granted {
    static void writes(Txn t, ShopKey shop, ItemKey item, ItemDraft draft, ItemPatch patch) {
        t.insert(draft, Keys.of(shop, item));
        t.put(draft, Keys.of(shop, item), Guards.none());
        t.insertAuto(draft, ItemKey.TYPE, List.of(shop));
        t.update(patch, Keys.of(shop, item), Guards.none());
        t.delete(Keys.of(shop, item), Guards.none());
        t.delete(Keys.of(shop), Guards.none());
    }
}
