// SPDX-License-Identifier: Apache-2.0
// Optional fields in the generated Java (spec/sdk-dsl.md 2): a nullable component (null is no
// value), `setX` and `clearX` in the patch, over HTTP and over the native protocol. Expected
// values are worked out by hand from the writes.
import com.oliviadb.client.NativeClient;
import com.oliviadb.client.OliviaDbClient;
import com.oliviadb.client.dsl.Db;
import com.oliviadb.gen.people.PeopleDb;
import com.oliviadb.gen.people.Note;
import com.oliviadb.gen.people.Person;
import com.oliviadb.gen.people.PersonTier;
import java.net.URI;
import java.util.Arrays;
import java.util.List;

public class Optional {
    static void eq(Object a, Object b, String what) {
        if (!java.util.Objects.equals(a, b)) {
            throw new AssertionError(what + ": " + a + " != " + b);
        }
    }

    static void run(Db db, String id) {
        db.insert(Person.all(), Person.newNode(id).name("Ann").phone("555").build());
        Person p = db.get(Person.key(id)).send();
        eq(Arrays.asList(p.phone(), p.note(), p.age(), p.tier()), Arrays.asList("555", null, null, null), "after insert");
        // A value, an empty string and a zero are not absent.
        db.update(Person.key(id), x -> x.setNote("").setAge(0));
        p = db.get(Person.key(id)).send();
        eq(Arrays.asList(p.note(), p.age(), p.phone()), Arrays.asList("", 0, "555"), "after set");
        // clear: absent again; the fields the patch does not name keep their values.
        db.update(Person.key(id), x -> x.clearNote().clearAge().setTier(PersonTier.GOLD));
        p = db.get(Person.key(id)).send();
        eq(Arrays.asList(p.note(), p.age(), p.phone(), p.tier()), Arrays.asList(null, null, "555", PersonTier.GOLD), "after clear");
        db.update(Person.key(id), x -> x.clearPhone().clearTier());
        p = db.get(Person.key(id)).send();
        eq(Arrays.asList(p.phone(), p.tier(), p.name()), Arrays.asList(null, null, "Ann"), "after clearing the rest");
    }

    public static void main(String[] args) {
        String key = System.getenv("OLIVIADB_KEY");
        String[] hp = System.getenv("OLIVIADB_NATIVE_ADDR").split(":");
        var http = new PeopleDb(OliviaDbClient.builder(URI.create(System.getenv("OLIVIADB_URL"))).apiKey(key).build());
        try (NativeClient nat = NativeClient.connectTcp(hp[0], Integer.parseInt(hp[1]), "token", key)) {
            var rows = new PeopleDb(nat);
            run(http, "H1");
            run(rows, "N1");
            Person a = http.get(Person.key("N1")).send();
            Person b = rows.get(Person.key("N1")).send();
            eq(List.of(a.id(), a.name()), List.of(b.id(), b.name()), "both transports");
            eq(a.phone(), b.phone(), "phone");
            // OliviaDB/oliviadb#280: a typed null in conditions (spec/schema.md 3). H1 and N1 have
            // no phone after `run`; P1 has one.
            http.insert(Person.all(), Person.newNode("P1").name("Bo").phone("1").build());
            for (Db db : List.of(http, rows)) {
                eq(db.list(Person.all(), w -> w.phoneIsNull()).send().nodes().stream().map(Person::id).toList(), List.of("H1", "N1"), "absent");
                eq(db.list(Person.all(), w -> w.phoneIsNotNull()).send().nodes().stream().map(Person::id).toList(), List.of("P1"), "present");
                db.txn(t -> {
                    t.check(Person.key("H1"), w -> w.phoneIsNull());
                    t.check(Person.key("P1"), w -> w.phoneIsNotNull());
                });
                for (boolean absent : new boolean[] {true, false}) {
                    try {
                        db.txn(t -> t.check(Person.key(absent ? "P1" : "H1"), w -> absent ? w.phoneIsNull() : w.phoneIsNotNull()));
                        throw new AssertionError("a false check passed");
                    } catch (RuntimeException e) {
                        eq(e.getMessage().contains("412"), true, "412: " + e.getMessage());
                    }
                }
            }
            // OliviaDB/oliviadb#352: a note has no key; the identity of a note read or inserted names it, whatever
            // is inserted before it since, where a position would name another note.
            for (Db db : List.of(http, rows)) {
                String id = db == http ? "H1" : "N1";
                var notes = Person.key(id).notes();
                var first = db.insert(notes, new Note.New("a")).twinId();
                db.insert(notes, new Note.New("b"));
                db.insert(notes, new Note.New("z"), com.oliviadb.client.dsl.Position.before(first));
                var read = db.list(notes).send().nodes();
                eq(read.stream().map(Note::text).toList(), List.of("z", "a", "b"), "placed before");
                eq(read.get(1).twinId(), first, "the same identity");
                db.delete(Person.key(id).note(first));
                eq(db.list(notes).send().nodes().stream().map(Note::text).toList(), List.of("z", "b"), "deleted by identity");
            }
        }
        System.out.println("dsl optional: all tasks passed over HTTP and the native protocol");
    }
}
