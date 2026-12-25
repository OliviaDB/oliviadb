// SPDX-License-Identifier: Apache-2.0
// The listings of API 2 (spec sdk-dsl 3.2, OliviaDB/oliviadb#353) against a server; the same steps and
// hand-worked expectations as listing.py, listing.ts and listing.rs. The programs are compiled with the four
// generated packages; the types are named in full because API 1 and API 2 use the same names.

import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.OliviaDbException;
import com.oliviadb.client.Snapshot;
import com.oliviadb.client.dsl.V2Db;
import com.oliviadb.client.v2.Change;
import com.oliviadb.client.v2.Cursor;
import com.oliviadb.client.v2.Guards;
import com.oliviadb.client.v2.Keys;
import com.oliviadb.client.v2.WireException;
import com.oliviadb.gen.shop.small.v2.ShopSmallV2;
import com.oliviadb.gen.shop.lister.v2.ShopListerV2;
import com.oliviadb.gen.shop.plain.v2.ShopPlainV2;
import com.oliviadb.client.NativeClient;
import com.oliviadb.client.v2.GroupField;
import com.oliviadb.client.v2.Cmp;
import java.time.LocalDate;
import java.math.BigDecimal;
import java.math.RoundingMode;
import java.net.URI;
import java.util.ArrayList;
import java.util.List;

public class Listing {
    static void check(boolean ok, Object what) {
        if (!ok) {
            throw new AssertionError(String.valueOf(what));
        }
    }

    static void equal(Object a, Object b) {
        check(a.equals(b), a + " is not " + b);
    }

    static <T> List<T> all(Iterable<T> items) {
        var out = new ArrayList<T>();
        items.forEach(out::add);
        return out;
    }

    static List<Long> seqs(List<ShopListerV2.Order> v) {
        return v.stream().map(o -> o.key().seq()).toList();
    }

    static List<Long> pseqs(List<ShopPlainV2.Order> v) {
        return v.stream().map(o -> o.key().seq()).toList();
    }

    static void refused(Runnable read) {
        try {
            read.run();
        } catch (OliviaDbException.ForbiddenException e) {
            return;
        }
        throw new AssertionError("a profile without as_of cannot promise one state");
    }

    static OliviaDbClient client(String key) {
        return OliviaDbClient.builder(URI.create(System.getenv("OLIVIADB_URL"))).apiKey(key).build();
    }

    public static void main(String[] args) {
        var db = new V2Db(client("k-ops"));
        var other = new V2Db(client("k-poster"));
        var c1 = new ShopListerV2.CustomerKey("C1");
        var p1 = new ShopPlainV2.CustomerKey("C1");
        var p2 = new ShopPlainV2.CustomerKey("C2");

        var orders = ShopListerV2.listCustomerOrders(c1).limit(2);
        equal(seqs(all(db.all(orders))), List.of(1L, 2L, 3L, 4L, 5L));
        equal(seqs(all(db.all(orders.descending()))), List.of(5L, 4L, 3L, 2L, 1L));
        var ends = orders.from(new ShopListerV2.OrderKey(2L)).to(new ShopListerV2.OrderKey(4L));
        equal(seqs(all(db.all(ends))), List.of(2L, 3L, 4L));
        equal(seqs(all(db.all(ends.descending()))), List.of(4L, 3L, 2L));

        var branch = ShopListerV2.listCustomersByBranch().from("B1").to("B1").limit(1);
        equal(all(db.all(branch)).stream().map(h -> h.path()).toList(), List.of("Customer/C1", "Customer/C2", "Customer/C4"));
        var hits = db.list(branch);
        check(hits.oneState() && hits.hasMore(), "the first page of the index");
        var again = db.list(branch.after(new Cursor(hits.cursor().toString())));
        equal(again.items().stream().map(h -> h.path()).toList(), List.of("Customer/C2"));

        // sdk-dsl 3.6: a node with what is under it, from one state; a cut goes on as a listing.
        var whole = db.getTree(ShopListerV2.CustomerSubtree::fromWire, c1);
        equal(whole.value().node().branch(), "B1");
        equal(seqs(whole.value().orders()), List.of(1L, 2L, 3L, 4L, 5L));
        check(whole.complete() && whole.rest(ShopListerV2.listCustomerOrders(c1)).isEmpty(), "a whole tree");
        var cut = db.getTree(ShopListerV2.CustomerSubtree::fromWire, 2, c1);
        equal(seqs(cut.value().orders()), List.of(1L, 2L));
        check(!cut.complete(), "a cut tree");
        var tail = db.list(cut.rest(ShopListerV2.listCustomerOrders(c1)).orElseThrow().limit(2));
        equal(seqs(tail.items()), List.of(3L, 4L));
        check(tail.oneState() && tail.version().equals(cut.version()), "the rest at the tree's state");
        var last = db.next(tail).orElseThrow();
        equal(seqs(last.items()), List.of(5L));
        check(last.oneState() && !last.hasMore(), "the last page of the rest");
        equal(db.getTreeAsOf(ShopListerV2.CustomerSubtree::fromWire, whole.version(), c1).value(), whole.value());
        // Without as_of the rest is read as it is now, and the page says so.
        var now = other.getTree(ShopPlainV2.CustomerSubtree::fromWire, 2, p1);
        var tail2 = other.list(now.rest(ShopPlainV2.listCustomerOrders(p1)).orElseThrow());
        equal(pseqs(tail2.items()), List.of(3L, 4L, 5L));
        check(!tail2.oneState(), "read as the data are now");

        // Without as_of a deletion shows; the key the page ended at may be the one deleted.
        var up = other.list(ShopPlainV2.listCustomerOrders(p1).limit(2));
        equal(pseqs(up.items()), List.of(1L, 2L));
        check(up.hasMore() && up.oneState(), "the first page");
        var pinned = db.list(orders.snapshot(Snapshot.REQUIRED));
        equal(seqs(pinned.items()), List.of(1L, 2L));
        other.delete(Keys.of(p1, new ShopPlainV2.OrderKey(2L)), Guards.none());
        other.delete(Keys.of(p1, new ShopPlainV2.OrderKey(3L)), Guards.none());
        var up2 = other.next(up).orElseThrow();
        equal(pseqs(up2.items()), List.of(4L, 5L));
        check(!up2.oneState(), "read without as_of");
        // The pinned listing still shows the state of its first page.
        var second = db.next(pinned).orElseThrow();
        equal(seqs(second.items()), List.of(3L, 4L));
        check(second.oneState(), "pinned");

        var down = other.list(ShopPlainV2.listCustomerOrders(p2).limit(2).descending());
        equal(pseqs(down.items()), List.of(5L, 4L));
        other.delete(Keys.of(p2, new ShopPlainV2.OrderKey(4L)), Guards.none());
        var down2 = other.next(down).orElseThrow();
        equal(pseqs(down2.items()), List.of(3L, 2L));
        var down3 = other.next(down2).orElseThrow();
        equal(pseqs(down3.items()), List.of(1L));
        check(!down3.hasMore(), "the last page");

        // A read gives the node's version; ifVersion refuses a write once the node changed (spec 4.11).
        var k1 = new ShopListerV2.OrderKey(1L);
        var read = db.getVersioned(ShopListerV2.Order::fromWire, c1, k1);
        equal(read.model().note(), "C1-1");
        var a = ShopListerV2.OrderPatch.keepAll().withNote(Change.set("a"));
        db.update(a, Keys.of(c1, k1), Guards.none().ifVersion(read.version()));
        try {
            db.update(a, Keys.of(c1, k1), Guards.none().ifVersion(read.version()));
            throw new AssertionError("the node changed since the version");
        } catch (OliviaDbException e) {
            equal(e.status(), 412);
        }
        // The version of a listing page is one too.
        var c = ShopListerV2.OrderPatch.keepAll().withNote(Change.set("c"));
        db.update(c, Keys.of(c1, k1), Guards.none().ifVersion(db.list(orders).version()));
        equal(db.get(ShopListerV2.Order::fromWire, c1, k1).note(), "c");
        // The stored result of a transaction by its idempotency key, without writing (spec schema.md 6.4).
        check(db.txnResult("e21:note").isEmpty(), "no request with the key yet");
        var d = ShopListerV2.OrderPatch.keepAll().withNote(Change.set("d"));
        var sent = db.transaction(t -> {
            t.idempotencyKey("e21:note");
            t.update(d, Keys.of(c1, k1), Guards.none());
        });
        var stored = db.txnResult("e21:note").orElseThrow();
        check(Boolean.TRUE.equals(stored.replayed()), "replayed");
        equal(stored.version(), sent.version());
        equal(db.get(ShopListerV2.Order::fromWire, c1, k1).note(), "d");

        // A writer of the test moves money between orders 1 and 5 of C4: every state sums to 50.00.
        var total = new BigDecimal("50.00");
        var c4 = ShopListerV2.listCustomerOrders(new ShopListerV2.CustomerKey("C4")).limit(1);
        var p4 = ShopPlainV2.listCustomerOrders(new ShopPlainV2.CustomerKey("C4")).limit(1);
        for (int i = 0; i < 10; i++) {
            var walk = db.all(c4.snapshot(Snapshot.REQUIRED));
            var sum = all(walk).stream().map(o -> new BigDecimal(o.amount().toString())).reduce(BigDecimal.ZERO, BigDecimal::add);
            check(sum.compareTo(total) == 0 && walk.oneState(), sum);
        }
        var pwalk = other.all(p4);
        equal(all(pwalk).size(), 5);
        check(!pwalk.oneState(), "read as the data changed");
        refused(() -> all(other.all(p4.snapshot(Snapshot.REQUIRED))));

        totals(db, total);
        old(total);
        System.out.println("java listings ok");
    }

    static void thrown(Runnable call) {
        try {
            call.run();
        } catch (WireException e) {
            return;
        }
        throw new AssertionError("not refused");
    }

    /** Totals (spec sdk-dsl 3.5), as in listing.py: the grants say {@code limit 2}, so they are folded from pages. */
    static void totals(V2Db db, BigDecimal total) {
        var amount = ShopListerV2.OrderFields.amount();
        var note = ShopListerV2.OrderFields.note();
        var c4all = ShopListerV2.listCustomerOrders(new ShopListerV2.CustomerKey("C4"));
        for (int i = 0; i < 10; i++) {
            var sum = db.sum(c4all, amount).orElseThrow();
            check(sum.compareTo(total) == 0, sum);
            equal(db.count(c4all), 5L);
        }
        var smallDb = new V2Db(client("k-small"));
        var s4 = ShopSmallV2.listCustomerOrders(new ShopSmallV2.CustomerKey("C4"));
        refused(() -> smallDb.sum(s4, ShopSmallV2.OrderFields.amount()));
        refused(() -> smallDb.count(s4));
        equal(smallDb.count(s4.snapshot(Snapshot.ANY)), 5L);

        // C2 has the orders 1, 2, 3 and 5, each of 10.00; order 1 becomes 10.01: 40.01 / 4 = 10.0025.
        var c2 = new ShopListerV2.CustomerKey("C2");
        var patch = ShopListerV2.OrderPatch.keepAll().withAmount(Change.set(new BigDecimal("10.01")));
        db.update(patch, Keys.of(c2, new ShopListerV2.OrderKey(1L)), Guards.none());
        var two = ShopListerV2.listCustomerOrders(c2);
        equal(db.count(two), 4L);
        equal(db.sum(two, amount).orElseThrow().toPlainString(), "40.01");
        equal(db.min(two, amount).orElseThrow().toPlainString(), "10.00");
        equal(db.max(two, amount).orElseThrow().toPlainString(), "10.01");
        equal(db.min(two, note).orElseThrow(), "C2-1");
        equal(db.max(two, note).orElseThrow(), "C2-5");
        equal(db.avg(two, amount, 2, RoundingMode.HALF_EVEN).orElseThrow().toPlainString(), "10.00");
        equal(db.avg(two, amount, 2, RoundingMode.UP).orElseThrow().toPlainString(), "10.01");
        equal(db.avg(two, amount, 3, RoundingMode.HALF_UP).orElseThrow().toPlainString(), "10.003");
        equal(db.avg(two, amount, 3, RoundingMode.HALF_EVEN).orElseThrow().toPlainString(), "10.002");
        equal(db.avg(two, amount, 4, RoundingMode.UNNECESSARY).orElseThrow().toPlainString(), "10.0025");
        thrown(() -> db.avg(two, amount, 2, RoundingMode.UNNECESSARY));
        var groups = db.groupBy(two, List.of(amount), amount).stream()
                .map(g -> g.key(amount).orElseThrow().toPlainString() + " " + g.count() + " "
                        + g.sum().orElseThrow().toPlainString())
                .sorted()
                .toList();
        equal(groups, List.of("10.00 3 30.00", "10.01 1 10.01"));
        var some = two.from(new ShopListerV2.OrderKey(2L)).to(new ShopListerV2.OrderKey(3L));
        equal(db.count(some), 2L);
        equal(db.sum(some, amount).orElseThrow().toPlainString(), "20.00");
        var none = two.from(new ShopListerV2.OrderKey(6L));
        equal(db.count(none), 0L);
        check(db.sum(none, amount).isEmpty() && db.min(none, note).isEmpty(), "no value");
        check(db.groupBy(none, List.of(amount)).isEmpty(), "no group");
        check(db.avg(none, amount, 2, RoundingMode.UP).isEmpty(), "no average");
        thrown(() -> db.count(two.limit(1)));
        thrown(() -> db.count(two.descending()));
        thrown(() -> db.count(ShopListerV2.listCustomersByBranch().to("B1")));

        // Group keys of a date (order n is placed on 2024-0n-15), a condition, and the native protocol:
        // C2 has the orders 1, 2, 3 and 5, 40.01 in all. Every listing is longer than the grant's `limit 2`.
        var placed = ShopListerV2.OrderFields.placed();
        equal(db.min(two, placed).orElseThrow(), LocalDate.parse("2024-01-15"));
        equal(db.max(two, placed).orElseThrow(), LocalDate.parse("2024-05-15"));
        var year = GroupField.year(placed);
        var years = db.groupBy(two, List.of(year), amount).stream()
                .map(g -> g.key(year).orElseThrow() + " " + g.count() + " " + g.sum().orElseThrow().toPlainString())
                .toList();
        equal(years, List.of("2024-01-01 4 40.01"));
        var month = GroupField.month(placed);
        var months = db.groupBy(two, List.of(month)).stream()
                .map(g -> g.key(month).orElseThrow() + " " + g.count())
                .sorted()
                .toList();
        equal(months, List.of("2024-01-01 1", "2024-02-01 1", "2024-03-01 1", "2024-05-01 1"));
        equal(db.groupBy(two, List.of(GroupField.year(placed), amount)).size(), 2);
        var third = two.where(new ShopListerV2.OrderCond(Cmp.eq("C2-3"), null, null));
        equal(db.count(third), 1L);
        equal(db.sum(third, amount).orElseThrow().toPlainString(), "10.00");
        var addr = System.getenv("OLIVIADB_NATIVE_ADDR").split(":");
        try (var conn = NativeClient.connectTcp(addr[0], Integer.parseInt(addr[1]), "token", "k-ops")) {
            var nat = new V2Db(conn);
            equal(nat.count(two), 4L);
            equal(nat.sum(two, amount).orElseThrow().toPlainString(), "40.01");
            equal(nat.max(two, placed).orElseThrow(), LocalDate.parse("2024-05-15"));
            equal(nat.groupBy(two, List.of(month)).size(), 4);
        }
        // Rounding of a negative average, by the definitions of java.math.RoundingMode: -40.01 / 4 = -10.0025.
        long[] seqs = {1, 2, 3, 5};
        for (long seq : seqs) {
            var to = ShopListerV2.OrderPatch.keepAll().withAmount(Change.set(new BigDecimal(seq == 1 ? "-10.01" : "-10.00")));
            db.update(to, Keys.of(c2, new ShopListerV2.OrderKey(seq)), Guards.none());
        }
        equal(db.avg(two, amount, 2, RoundingMode.FLOOR).orElseThrow().toPlainString(), "-10.01");
        equal(db.avg(two, amount, 2, RoundingMode.CEILING).orElseThrow().toPlainString(), "-10.00");
        equal(db.avg(two, amount, 2, RoundingMode.DOWN).orElseThrow().toPlainString(), "-10.00");
        equal(db.avg(two, amount, 2, RoundingMode.UP).orElseThrow().toPlainString(), "-10.01");
        equal(db.avg(two, amount, 3, RoundingMode.HALF_UP).orElseThrow().toPlainString(), "-10.003");
        equal(db.avg(two, amount, 3, RoundingMode.HALF_EVEN).orElseThrow().toPlainString(), "-10.002");
    }

    /** The same in API 1: totals, and the iteration's sign. */
    static void old(BigDecimal total) {
        var old = new com.oliviadb.gen.shop.lister.ShopDb(client("k-ops"));
        var oldp = new com.oliviadb.gen.shop.plain.ShopDb(client("k-poster"));
        var o4 = com.oliviadb.gen.shop.lister.Customer.key("C4").orders();
        var q4 = com.oliviadb.gen.shop.plain.Customer.key("C4").orders();
        var amount = com.oliviadb.gen.shop.lister.Order.Fields.amount();
        var pamount = com.oliviadb.gen.shop.plain.Order.Fields.amount();
        for (int i = 0; i < 10; i++) {
            var sum = old.list(o4).limit(1).snapshot(Snapshot.REQUIRED).sum(amount).orElseThrow();
            check(sum.compareTo(total) == 0, sum);
            equal(old.list(o4).limit(1).snapshot(Snapshot.REQUIRED).count(), 5L);
            var w = old.list(o4).limit(1).snapshot(Snapshot.REQUIRED).walk();
            equal(all(w).size(), 5);
            check(w.oneState(), "pinned");
        }
        var w = oldp.list(q4).limit(1).walk();
        equal(all(w).size(), 5);
        check(!w.oneState(), "read as the data changed");
        equal(oldp.list(q4).limit(1).count(), 5L);
        check(oldp.list(q4).snapshot(Snapshot.REQUIRED).sum(pamount).orElseThrow().compareTo(total) == 0, "one page");
        refused(() -> oldp.list(q4).limit(1).snapshot(Snapshot.REQUIRED).sum(pamount));
        refused(() -> oldp.list(q4).limit(1).snapshot(Snapshot.REQUIRED).count());
        refused(() -> oldp.list(q4).limit(1).snapshot(Snapshot.REQUIRED).min(pamount));
        refused(() -> all(oldp.list(q4).limit(1).snapshot(Snapshot.REQUIRED).all()));
        refused(() -> oldp.list(q4).limit(1).snapshot(Snapshot.REQUIRED).send().following());
        var first = oldp.list(q4).limit(1).send();
        var page = first.following().orElseThrow();
        check(first.oneState() && !page.oneState(), "the second page was not pinned");
    }
}
