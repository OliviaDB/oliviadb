// SPDX-License-Identifier: Apache-2.0
// Must not type-check: `sum` takes an integer or decimal field, and `note` is a string (spec sdk-dsl 3.5).
import com.oliviadb.client.dsl.V2Db;
import com.oliviadb.gen.shop.lister.v2.ShopListerV2;

final class BadTotal {
    private BadTotal() {}

    static Object f(V2Db db) {
        var orders = ShopListerV2.listCustomerOrders(new ShopListerV2.CustomerKey("C1"));
        return db.sum(orders, ShopListerV2.OrderFields.note());
    }
}
