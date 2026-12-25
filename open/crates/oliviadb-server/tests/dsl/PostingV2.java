// SPDX-License-Identifier: Apache-2.0
// Reads, a check, a bound key and the rerun inside a transaction of API 2 (spec sdk-dsl 3) against a
// server, on both transports. The expected values follow from the steps by hand.
import com.oliviadb.client.NativeClient;
import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.OliviaDbException.PreconditionFailedException;
import com.oliviadb.client.dsl.V2Db;
import com.oliviadb.client.v2.BoundValue;
import com.oliviadb.client.v2.Change;
import com.oliviadb.client.v2.Cmp;
import com.oliviadb.client.v2.Guards;
import com.oliviadb.client.v2.Keys;
import com.oliviadb.client.v2.Txn;
import com.oliviadb.client.v2.Version;
import com.oliviadb.client.v2.Written;
import com.oliviadb.gen.bank.poster.v2.BankPosterV2.Entry;
import com.oliviadb.gen.bank.poster.v2.BankPosterV2.EntryDraft;
import com.oliviadb.gen.bank.poster.v2.BankPosterV2.EntryKey;
import com.oliviadb.gen.bank.poster.v2.BankPosterV2.Ledger;
import com.oliviadb.gen.bank.poster.v2.BankPosterV2.LedgerCond;
import com.oliviadb.gen.bank.poster.v2.BankPosterV2.LedgerDraft;
import com.oliviadb.gen.bank.poster.v2.BankPosterV2.LedgerKey;
import com.oliviadb.gen.bank.poster.v2.BankPosterV2.LedgerPatch;
import com.oliviadb.gen.bank.poster.v2.BankPosterV2.LedgerStatus;
import java.net.URI;
import java.util.ArrayList;
import java.util.List;
import java.util.Optional;
import java.util.concurrent.atomic.AtomicReference;
import java.util.function.Consumer;

public class PostingV2 {
    static void check(boolean ok, String what) {
        if (!ok) {
            throw new AssertionError(what);
        }
    }

    static PreconditionFailedException refused(Runnable f) {
        try {
            f.run();
        } catch (PreconditionFailedException e) {
            return e;
        }
        throw new AssertionError("not refused");
    }

    static void run(V2Db db, String name) {
        var key = new LedgerKey(name);
        var at = Keys.of(key);
        db.insert(new LedgerDraft(LedgerStatus.OPEN, 0L), at);
        var plusOne = LedgerPatch.keepAll().withAddNextSeq(Optional.of(1L));
        var isOpen = new LedgerCond(Cmp.eq(LedgerStatus.OPEN), null);
        Runnable bump = () -> db.update(plusOne, at, Guards.none());

        var bound = new AtomicReference<BoundValue>();
        Written w = db.runTxn(t -> {
            t.check(isOpen, key);
            bound.set(t.updateAs(plusOne, at, "s", "next_seq"));
            t.insertBound(new EntryDraft("posted"), bound.get(), EntryKey.TYPE, List.of(key));
        });
        check(bound.get().valueIn(w).asText().equals("1"), "the bound value " + w);
        check(w.results().get(2).path().equals("Ledger/" + name + "/Entry/1"), "the path " + w);
        check(db.get(Entry::fromWire, key, new EntryKey(1L)).memo().equals("posted"), "memo");

        // A failed check names the field and is not run again.
        db.update(LedgerPatch.keepAll().withStatus(Change.set(LedgerStatus.CLOSED)), at, Guards.none());
        var runs = new ArrayList<Integer>();
        var e = refused(() -> db.runTxn(t -> {
            runs.add(t.attempt());
            t.check(isOpen, key);
            t.update(plusOne, at, Guards.none());
        }));
        check(e.field().orElseThrow().equals("status") && runs.equals(List.of(1)), "check " + runs);
        check(db.get(Ledger::fromWire, key).nextSeq() == 1L, "after the check");

        // A node the run read and another writer changed: the run is repeated.
        runs.clear();
        db.runTxn(t -> {
            runs.add(t.attempt());
            check(t.read(Ledger::fromWire, key).model().nextSeq() == (long) t.attempt(), "read");
            if (t.attempt() == 1) {
                bump.run();
            }
            t.update(LedgerPatch.keepAll().withStatus(Change.set(LedgerStatus.OPEN)), at, Guards.none());
        });
        check(runs.equals(List.of(1, 2)) && db.get(Ledger::fromWire, key).nextSeq() == 2L, "rerun " + runs);

        // A version read outside the transaction is as stale in the next run: raised at once.
        Version old = db.getVersioned(Ledger::fromWire, key).version();
        bump.run();
        runs.clear();
        refused(() -> db.runTxn(t -> {
            runs.add(t.attempt());
            t.unchangedSince(old, key);
            t.update(plusOne, at, Guards.none());
        }));
        check(runs.equals(List.of(1)) && db.get(Ledger::fromWire, key).nextSeq() == 3L, "stale " + runs);

        runs.clear();
        db.runTxn(t -> {
            runs.add(t.attempt());
            boolean first = t.attempt() == 1;
            t.updateChecked(Ledger::fromWire, at, m -> {
                if (first) {
                    bump.run();
                }
                return Optional.of(LedgerPatch.keepAll().withNextSeq(Change.set(m.nextSeq() + 10)));
            });
        });
        check(runs.equals(List.of(1, 2)) && db.get(Ledger::fromWire, key).nextSeq() == 14L, "checked " + runs);

        // No rerun with no retries, and transaction() runs once.
        Consumer<Txn> once = t -> {
            runs.add(t.attempt());
            t.read(Ledger::fromWire, key);
            bump.run();
            t.update(plusOne, at, Guards.none());
        };
        for (Runnable send : List.<Runnable>of(() -> db.runTxn(once, 0), () -> db.transaction(once))) {
            runs.clear();
            refused(send);
            check(runs.equals(List.of(1)), "once " + runs);
        }
        check(db.get(Ledger::fromWire, key).nextSeq() == 16L, "the end");
    }

    public static void main(String[] args) {
        String[] hp = System.getenv("OLIVIADB_NATIVE_ADDR").split(":");
        try (var http = OliviaDbClient.builder(URI.create(System.getenv("OLIVIADB_URL"))).apiKey("k-poster").build();
                var nativeClient = NativeClient.connectTcp(hp[0], Integer.parseInt(hp[1]), "token", "k-poster")) {
            run(new V2Db(http), "H");
            run(new V2Db(nativeClient), "N");
        }
    }
}
