// SPDX-License-Identifier: Apache-2.0
// Declared conditions, index names, a field of another node and the conflicts of a 409 in the generated
// Java (spec/sdk-dsl.md 3.1), over HTTP and over the native protocol. The same requests and hand-worked
// expectations (spec/schema.md 4.21, spec/native-protocol.md 4.11) as cond.py.
import com.oliviadb.client.NativeClient;
import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.OliviaDbException;
import com.oliviadb.client.dsl.Guards;
import com.oliviadb.client.dsl.Operand;
import com.oliviadb.client.dsl.Where;
import com.oliviadb.gen.cond.Account;
import com.oliviadb.gen.cond.AccountPath;
import com.oliviadb.gen.cond.AccountStatus;
import com.oliviadb.gen.cond.CondDb;
import com.oliviadb.gen.cond.Customer;
import com.oliviadb.gen.cond.IndexName;
import java.math.BigDecimal;
import java.net.URI;
import java.util.List;
import java.util.Objects;

public class Cond {
    static void eq(Object a, Object b, String what) {
        if (!Objects.equals(a, b)) {
            throw new AssertionError(what + ": " + a + " != " + b);
        }
    }

    static String why(OliviaDbException.ConditionFailedException e) {
        var c = e.condition(Account.Condition.class);
        if (c.isEmpty()) {
            return "other";
        }
        return switch (c.get()) {
            case OPEN -> "closed";
            case FUNDS -> "no funds";
        };
    }

    static OliviaDbException.ConditionFailedException refused(Runnable r) {
        try {
            r.run();
        } catch (OliviaDbException.ConditionFailedException e) {
            return e;
        }
        throw new AssertionError("not refused");
    }

    static void post(CondDb db, AccountPath p, String amount, Guards g) {
        db.txn(t -> {
            t.update(p, a -> a.addBalance(new BigDecimal(amount)), g);
        });
    }

    static Guards both() {
        return Guards.none().require(Account.Condition.OPEN, Account.Condition.FUNDS);
    }

    static void run(CondDb db, String cid) {
        db.insert(Customer.all(), new Customer.New(cid, "n"));
        var mine = Customer.key(cid);
        var eur = mine.account("eur");
        var usd = mine.account("usd");
        db.insert(mine.accounts(), new Account.New("eur", new BigDecimal("10.00"), AccountStatus.OPEN, "EUR", cid + "eur", 1));
        db.insert(mine.accounts(), new Account.New("usd", new BigDecimal("10.00"), AccountStatus.CLOSED, "USD", cid + "usd", 1));
        post(db, eur, "-4.00", both());
        eq(db.get(eur).send().balance().toPlainString(), "6.00", "balance");
        var e = refused(() -> post(db, eur, "-100.00", both()));
        eq(List.of(why(e), e.problem().path("condition").asInt()), List.of("no funds", 1), "funds");
        eq(why(refused(() -> post(db, usd, "1.00", both()))), "closed", "open");
        e = refused(() -> db.txn(t -> {
            t.delete(usd, Guards.none().require(Account.Condition.OPEN));
        }));
        eq(why(e), "closed", "delete");
        // An ad-hoc condition is no declared one.
        var ad = Guards.none().where(new Account.Where().balance(Where.Order.GT, new BigDecimal("100")));
        eq(why(refused(() -> post(db, eur, "1.00", ad))), "other", "ad hoc");
        // A field of another node: the currencies differ.
        var other = Guards.none()
                .where(new Account.Where().currency(Where.Equality.EQ, Operand.fieldOf(usd, "currency")));
        e = refused(() -> post(db, eur, "1.00", other));
        eq(e.problem().path("expected").asText(), "USD", "field of");
        post(db, eur, "1.00", Guards.none()
                .where(new Account.Where().currency(Where.Equality.EQ, Operand.fieldOf(eur, "currency"))));
        // A condition of another node type is refused before anything is sent.
        try {
            db.txn(t -> {
                t.update(mine, c -> c.setName("x"), Guards.none().require(Account.Condition.OPEN));
            });
            throw new AssertionError("a condition of another type was sent");
        } catch (IllegalArgumentException expected) {
            // refused
        }
        // Index names and every conflict of a transaction.
        try {
            db.txn(t -> {
                for (var no : List.of("eur", "usd")) {
                    t.insert(mine.accounts(), new Account.New(no + "2", BigDecimal.ZERO, AccountStatus.OPEN, "X", cid + no, 1));
                }
            });
            throw new AssertionError("the duplicates were written");
        } catch (OliviaDbException.ConflictException c) {
            eq(c.index().orElse(null), IndexName.ACCOUNT_IBAN, "index");
            eq(c.conflicts().stream().map(x -> x.opIndex() + " " + x.index().orElse(null)).toList(),
                    List.of("0 " + IndexName.ACCOUNT_IBAN, "1 " + IndexName.ACCOUNT_IBAN), "conflicts");
        }
    }

    public static void main(String[] args) throws Exception {
        var key = System.getenv("OLIVIADB_KEY");
        run(new CondDb(OliviaDbClient.builder(URI.create(System.getenv("OLIVIADB_URL"))).apiKey(key).build()), "c1");
        var addr = System.getenv("OLIVIADB_NATIVE_ADDR").split(":");
        try (var native_ = NativeClient.connectTcp(addr[0], Integer.parseInt(addr[1]), "token", key)) {
            run(new CondDb(native_), "c2");
        }
        System.out.println("cond ok");
    }
}
