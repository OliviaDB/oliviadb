// SPDX-License-Identifier: Apache-2.0
// Declared conditions through the API 2 types (spec/sdk-dsl.md 3.1), as cond_v2.py.
import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.OliviaDbException;
import com.oliviadb.client.dsl.V2Db;
import com.oliviadb.client.v2.Change;
import com.oliviadb.client.v2.Guards;
import com.oliviadb.client.v2.Keys;
import com.oliviadb.gen.condv2.CondCndV2;
import java.math.BigDecimal;
import java.net.URI;

public class CondV2 {
    public static void main(String[] args) {
        var db = new V2Db(OliviaDbClient.builder(URI.create(System.getenv("OLIVIADB_URL")))
                .apiKey(System.getenv("OLIVIADB_KEY"))
                .build());
        var customer = new CondCndV2.CustomerKey("v2j");
        var account = new CondCndV2.AccountKey("a");
        db.put(new CondCndV2.CustomerDraft("n"), Keys.of(customer), Guards.none());
        db.put(
                new CondCndV2.AccountDraft(new BigDecimal("1.00"), CondCndV2.AccountStatus.CLOSED, "EUR", "v2ja", 1),
                Keys.of(customer, account),
                Guards.none());
        var patch = CondCndV2.AccountPatch.keepAll().withCurrency(Change.set("USD"));
        try {
            db.update(patch, Keys.of(customer, account), Guards.none().require(CondCndV2.AccountCondition.OPEN));
            throw new AssertionError("not refused");
        } catch (OliviaDbException.ConditionFailedException e) {
            if (e.condition(CondCndV2.AccountCondition.class).orElse(null) != CondCndV2.AccountCondition.OPEN) {
                throw e;
            }
        }
        db.update(patch, Keys.of(customer, account), Guards.none().require(CondCndV2.AccountCondition.FUNDS));
        if (!CondCndV2.IndexName.ACCOUNT_IBAN.equals("account_iban")) {
            throw new AssertionError("index name");
        }
        System.out.println("cond v2 ok");
    }
}
