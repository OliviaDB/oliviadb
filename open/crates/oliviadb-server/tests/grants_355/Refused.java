// SPDX-License-Identifier: Apache-2.0
// Profile `some`: its writes are of Tag only, so none of these compiles (OliviaDB/oliviadb#355).
import com.oliviadb.client.v2.Guards;
import com.oliviadb.client.v2.Keys;
import com.oliviadb.client.v2.Txn;
import com.oliviadb.gen.grants.some.v2.GrantsSomeV2.ItemKey;
import com.oliviadb.gen.grants.some.v2.GrantsSomeV2.ShopKey;
import com.oliviadb.gen.grants.some.v2.GrantsSomeV2.TagDraft;
import com.oliviadb.gen.grants.some.v2.GrantsSomeV2.TagPatch;
import java.util.List;

public class Refused {
    static void writes(Txn t, ShopKey shop, ItemKey item, TagDraft draft, TagPatch patch) {
        t.insert(draft, Keys.of(shop, item));
        t.update(patch, Keys.of(shop, item), Guards.none());
        t.delete(Keys.of(shop, item), Guards.none());
        t.delete(Keys.of(shop), Guards.none());
        t.insertAuto(draft, ItemKey.TYPE, List.of(shop));
    }
}
