// SPDX-License-Identifier: Apache-2.0
// One DL/I program, the same calls, on three targets (bench/dli-jdbc/README.md):
//   olivia-local   OliviaDB's DL/I in this process (liboliviadb_dli through the Java binding)
//   olivia-server  OliviaDB's DL/I server (the same binding in client mode, native protocol, TLS)
//   pg             a DL/I-to-JDBC adapter over PostgreSQL (the reference adapter below)
// Every call's status code, segment name and I/O area go into a CRC per workload and program;
// run.sh fails when two targets disagree. Status codes the adapter returns follow the manuals:
// GE not found, GB end of database (Messages and Codes, Volume 4, GC19-4243-03, "DL/I status
// codes", PDF p.146-147), GA when an unqualified GN or GNP crosses into a higher level (same,
// "GA", PDF p.146); hierarchic sequence and HIDAM roots in ascending key (Application
// Programming APIs, SC19-3647-04, "GN/GHN call", PDF p.27-29); GNP limited to the dependents
// of the parent the last GU established, GE after the last (PDF p.31, p.193).
package bench;

import com.oliviadb.dli.DliProgram;
import com.oliviadb.dli.OliviaDbSystem;
import com.oliviadb.dli.Pcb;
import com.oliviadb.dli.Runtime;
import com.zaxxer.hikari.HikariConfig;
import com.zaxxer.hikari.HikariDataSource;
import java.lang.management.ManagementFactory;
import java.nio.charset.StandardCharsets;
import java.nio.file.Path;
import java.sql.Connection;
import java.sql.PreparedStatement;
import java.sql.ResultSet;
import java.sql.SQLException;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Locale;
import java.util.SplittableRandom;
import java.util.concurrent.CyclicBarrier;
import java.util.zip.CRC32;

public final class DliJdbc {
    static final int ACCTS = 2, TXNS = 10;
    static final int[] LEN = {0, 200, 120, 80};
    static final String[] SEG = {"", "CUSTOMER", "ACCOUNT", "TXN"};

    static String cust(long i) { return String.format("C%09d", i); }
    static String acct(long i, int j) { return String.format("A%011d", i * ACCTS + j); }
    static String txn(long i, int j, int k) { return String.format("T%015d", (i * ACCTS + j) * TXNS + k); }

    static byte[] fill(String key, int len, long seed) {
        byte[] b = new byte[len];
        byte[] k = key.getBytes(StandardCharsets.US_ASCII);
        System.arraycopy(k, 0, b, 0, k.length);
        long x = seed * 0x9E3779B97F4A7C15L | 1;
        for (int i = k.length; i < len; i++) {
            x ^= x << 13; x ^= x >>> 7; x ^= x << 17;
            b[i] = (byte) ('a' + Math.floorMod(x, 26));
        }
        return b;
    }
    static byte[] custData(long i) { return fill(cust(i), 200, i); }
    static byte[] acctData(long i, int j) {
        byte[] b = fill(acct(i, j), 120, i * 7 + j);
        byte[] bal = String.format("%015d", 1000 * (i % 97) + j).getBytes(StandardCharsets.US_ASCII);
        System.arraycopy(bal, 0, b, 12, 15);
        return b;
    }
    static byte[] txnData(long i, int j, int k) { return fill(txn(i, j, k), 80, (i * 7 + j) * 31 + k); }

    static String ssa(String seg, String field, String value) {
        return String.format("%-8s(%-8s= %s)", seg, field, value);
    }

    // ---- the call interface both sides implement ----

    interface Dli extends AutoCloseable {
        /** One call on the PSB's database PCB; returns status code + segment name. */
        String call(String func, byte[] io, String... ssas);
        void sync();
        @Override void close();
    }

    static final class Olivia implements Dli {
        final DliProgram prog;
        final Pcb pcb;
        OliviaDbSystem own; // client mode: each program has its own system, so its own connection
        Olivia(OliviaDbSystem sys, boolean owns) {
            this(sys);
            if (owns) own = sys;
        }
        Olivia(OliviaDbSystem sys) {
            prog = sys.schedule("BANKPSB", Runtime.ASCII_LE);
            pcb = prog.pcb(1);
        }
        public String call(String func, byte[] io, String... ssas) {
            String st = ssas.length == 0 ? pcb.call(func, io).code() : pcb.call(func, io, ssas).code();
            return st + pcb.segmentName().trim();
        }
        public void sync() { prog.sync(); }
        public void close() { prog.close(); if (own != null) own.close(); }
    }

    /**
     * The reference DL/I-to-JDBC adapter. Tables: one per segment type, carrying the parents'
     * keys, primary key the hierarchic path (schema.sql). GU: one prepared SELECT by the full
     * key. GN and GNP: keyset reads in hierarchic order, BATCH rows a round trip, served from a
     * buffer until it runs out or another call moves the position. GHU: SELECT ... FOR UPDATE.
     * ISRT, REPL, DLET: prepared statements in the open transaction; a sync point is COMMIT.
     * One pooled connection per program (HikariCP).
     */
    static final class Jdbc implements Dli {
        static final int BATCH = Integer.getInteger("bench.batch", 64);
        final Connection c;
        final PreparedStatement guC, guA, guAU, guT, gn, gnp, gnA, gnAU, replA;
        // Position: level and keys of the current segment; parentage (customer) from GU.
        int lvl;
        String pc = "", pa = "", pt = "", parent;
        // Prefetched rows of the last GN/GNP keyset read: {level, c, a, t} and data.
        final ArrayDeque<Object[]> buf = new ArrayDeque<>();
        String bufKind; // "GN", "GNP", "GNACCOUNT" the buffer belongs to
        boolean bufEnd;
        String[] held; // GHU's segment, for REPL
        boolean tx;

        Jdbc(HikariDataSource ds) {
            try {
                c = ds.getConnection();
                c.setAutoCommit(true);
                guC = c.prepareStatement("SELECT data FROM customer WHERE custno = ?");
                guA = c.prepareStatement("SELECT data FROM account WHERE custno = ? AND acctno = ?");
                guAU = c.prepareStatement("SELECT data FROM account WHERE custno = ? AND acctno = ? FOR UPDATE");
                guT = c.prepareStatement("SELECT data FROM txn WHERE custno = ? AND acctno = ? AND txnno = ?");
                String e = "''::text COLLATE \"C\"";
                gn = c.prepareStatement(
                    "(SELECT 1 AS l, custno, " + e + " AS acctno, " + e + " AS txnno, data FROM customer WHERE custno > ? ORDER BY custno LIMIT ?)"
                    + " UNION ALL (SELECT 2, custno, acctno, " + e + ", data FROM account WHERE (custno, acctno) > (?, ?) ORDER BY custno, acctno LIMIT ?)"
                    + " UNION ALL (SELECT 3, custno, acctno, txnno, data FROM txn WHERE (custno, acctno, txnno) > (?, ?, ?) ORDER BY custno, acctno, txnno LIMIT ?)"
                    + " ORDER BY 2, 3, 4 LIMIT ?");
                gnp = c.prepareStatement(
                    "(SELECT 2 AS l, custno, acctno, " + e + " AS txnno, data FROM account WHERE custno = ? AND acctno > ? ORDER BY acctno LIMIT ?)"
                    + " UNION ALL (SELECT 3, custno, acctno, txnno, data FROM txn WHERE custno = ? AND (acctno, txnno) > (?, ?) ORDER BY acctno, txnno LIMIT ?)"
                    + " ORDER BY 3, 4 LIMIT ?");
                gnA = c.prepareStatement("SELECT custno, acctno, data FROM account WHERE (custno, acctno) > (?, ?) ORDER BY custno, acctno LIMIT ?");
                gnAU = c.prepareStatement("SELECT custno, acctno, data FROM account WHERE (custno, acctno) > (?, ?) ORDER BY custno, acctno LIMIT ? FOR UPDATE");
                replA = c.prepareStatement("UPDATE account SET data = ? WHERE custno = ? AND acctno = ?");
            } catch (SQLException ex) {
                throw new IllegalStateException(ex);
            }
        }

        void begin() throws SQLException {
            if (!tx) { c.setAutoCommit(false); tx = true; }
        }

        static String val(String ssa) { return ssa.substring(ssa.indexOf("= ") + 2, ssa.length() - 1); }

        String set(int l, String cc, String a, String t, byte[] data, byte[] io, boolean gn) {
            String st = "  ";
            if (gn && lvl > 0 && l < lvl) st = "GA";
            lvl = l; pc = cc; pa = a; pt = t;
            System.arraycopy(data, 0, io, 0, data.length);
            return st + SEG[l];
        }

        public String call(String func, byte[] io, String... ssas) {
            try {
                switch (func) {
                    case "GU": case "GHU": {
                        buf.clear(); bufKind = null;
                        boolean hold = func.equals("GHU");
                        PreparedStatement p; int l;
                        if (ssas.length == 1) { p = guC; p.setString(1, val(ssas[0])); l = 1; }
                        else if (ssas.length == 2) {
                            if (hold) begin();
                            p = hold ? guAU : guA; p.setString(1, val(ssas[0])); p.setString(2, val(ssas[1])); l = 2;
                        } else { p = guT; p.setString(1, val(ssas[0])); p.setString(2, val(ssas[1])); p.setString(3, val(ssas[2])); l = 3; }
                        try (ResultSet r = p.executeQuery()) {
                            if (!r.next()) return "GE" + SEG[lvl];
                            String cc = val(ssas[0]), a = l > 1 ? val(ssas[1]) : "", t = l > 2 ? val(ssas[2]) : "";
                            parent = cc;
                            if (hold) held = new String[] {cc, a};
                            return set(l, cc, a, t, r.getBytes(1), io, false);
                        }
                    }
                    case "GN": case "GHN": {
                        if (ssas.length == 1) return gnAccount(io, func.equals("GHN"));
                        if (!"GN".equals(bufKind)) { buf.clear(); bufEnd = false; bufKind = "GN"; }
                        if (buf.isEmpty() && !bufEnd) {
                            gn.setString(1, pc); gn.setInt(2, BATCH);
                            gn.setString(3, pc); gn.setString(4, pa); gn.setInt(5, BATCH);
                            gn.setString(6, pc); gn.setString(7, pa); gn.setString(8, pt); gn.setInt(9, BATCH);
                            gn.setInt(10, BATCH);
                            fill(gn);
                        }
                        Object[] row = buf.poll();
                        if (row == null) return "GB" + SEG[lvl];
                        return set((Integer) row[0], (String) row[1], (String) row[2], (String) row[3], (byte[]) row[4], io, true);
                    }
                    case "GNP": {
                        if (!"GNP".equals(bufKind)) { buf.clear(); bufEnd = false; bufKind = "GNP"; }
                        if (buf.isEmpty() && !bufEnd) {
                            String a = lvl == 1 ? "" : pa, t = lvl == 3 ? pt : "";
                            gnp.setString(1, parent); gnp.setString(2, a); gnp.setInt(3, BATCH);
                            gnp.setString(4, parent); gnp.setString(5, a); gnp.setString(6, t); gnp.setInt(7, BATCH);
                            gnp.setInt(8, BATCH);
                            fill(gnp);
                        }
                        Object[] row = buf.poll();
                        if (row == null) return "GE" + SEG[lvl];
                        return set((Integer) row[0], (String) row[1], (String) row[2], (String) row[3], (byte[]) row[4], io, true);
                    }
                    case "REPL": {
                        begin();
                        replA.setBytes(1, Arrays.copyOf(io, 120)); replA.setString(2, held[0]); replA.setString(3, held[1]);
                        replA.executeUpdate();
                        held = null;
                        return "  " + SEG[lvl];
                    }
                    default: throw new IllegalArgumentException("the adapter of this bench has no " + func);
                }
            } catch (SQLException ex) {
                throw new IllegalStateException(ex);
            }
        }

        /** GN (or GHN) qualified on the segment type ACCOUNT: the next account in key order. */
        String gnAccount(byte[] io, boolean hold) throws SQLException {
            String kind = hold ? "GHNACCOUNT" : "GNACCOUNT";
            if (!kind.equals(bufKind)) { buf.clear(); bufEnd = false; bufKind = kind; }
            if (buf.isEmpty() && !bufEnd) {
                if (hold) begin();
                PreparedStatement p = hold ? gnAU : gnA;
                p.setString(1, pc); p.setString(2, lvl >= 2 ? pa : ""); p.setInt(3, BATCH);
                try (ResultSet r = p.executeQuery()) {
                    int n = 0;
                    while (r.next()) { buf.add(new Object[] {2, r.getString(1), r.getString(2), "", r.getBytes(3)}); n++; }
                    bufEnd = n < BATCH;
                }
            }
            Object[] row = buf.poll();
            if (row == null) return "GB" + SEG[lvl];
            if (hold) held = new String[] {(String) row[1], (String) row[2]};
            return set(2, (String) row[1], (String) row[2], "", (byte[]) row[4], io, false);
        }

        void fill(PreparedStatement p) throws SQLException {
            try (ResultSet r = p.executeQuery()) {
                int n = 0;
                while (r.next()) { buf.add(new Object[] {r.getInt(1), r.getString(2), r.getString(3), r.getString(4), r.getBytes(5)}); n++; }
                bufEnd = n < BATCH;
            }
        }

        public void sync() {
            try {
                if (tx) { c.commit(); c.setAutoCommit(true); tx = false; }
                // A sync point keeps no position on either side we rely on; the buffer goes.
                buf.clear(); bufKind = null;
            } catch (SQLException ex) {
                throw new IllegalStateException(ex);
            }
        }
        public void close() {
            try { sync(); c.close(); } catch (SQLException ex) { throw new IllegalStateException(ex); }
        }
    }

    // ---- workloads ----

    static final class Ctx {
        final long customers; final int prog, progs; final SplittableRandom rng; final CRC32 crc = new CRC32();
        long calls;
        Ctx(long customers, int prog, int progs, long seed) { this.customers = customers; this.prog = prog; this.progs = progs; rng = new SplittableRandom(seed); }
        long customer() { return prog + (long) progs * rng.nextLong(customers / progs); }
        static final boolean TRACE = System.getenv("BENCH_TRACE") != null;
        String rec(String st, byte[] io) {
            calls++;
            if (TRACE) System.err.println(prog + " " + st + " " + new String(io, 0, 30, StandardCharsets.US_ASCII));
            // The segment name feedback is compared only with the segment returned; after GE or
            // GB the PCB's segment name is not part of the comparison.
            boolean got = st.startsWith("  ") || st.startsWith("GA");
            crc.update((got ? st : st.substring(0, 2)).getBytes(StandardCharsets.US_ASCII));
            String seg = st.substring(2);
            int l = seg.isEmpty() ? 0 : Arrays.asList(SEG).indexOf(seg);
            if (st.startsWith("  ") || st.startsWith("GA")) crc.update(io, 0, LEN[l]);
            return st.substring(0, 2);
        }
    }

    interface Op { void run(Dli d, Ctx c, long n); }

    static void gu(Dli d, Ctx c, long n) {
        byte[] io = new byte[200];
        c.rec(d.call("GU", io, ssa("CUSTOMER", "CUSTNO", cust(c.customer()))), io);
    }

    static void dossier(Dli d, Ctx c, long n) {
        byte[] io = new byte[200];
        c.rec(d.call("GU", io, ssa("CUSTOMER", "CUSTNO", cust(c.customer()))), io);
        String st;
        do { st = c.rec(d.call("GNP", io), io); } while (st.equals("  ") || st.equals("GA"));
    }

    static void update(Dli d, Ctx c, long i, int j) {
        byte[] io = new byte[200];
        c.rec(d.call("GHU", io, ssa("CUSTOMER", "CUSTNO", cust(i)), ssa("ACCOUNT", "ACCTNO", acct(i, j))), io);
        long bal = Long.parseLong(new String(io, 12, 15, StandardCharsets.US_ASCII)) + 1;
        System.arraycopy(String.format("%015d", bal).getBytes(StandardCharsets.US_ASCII), 0, io, 12, 15);
        c.rec(d.call("REPL", io), io);
    }

    /** The online mix: 60 % GU of a customer, 20 % the customer's dossier, 20 % an account update with its sync point. */
    static void mix(Dli d, Ctx c, long n) {
        int r = c.rng.nextInt(100);
        if (r < 60) gu(d, c, n);
        else if (r < 80) dossier(d, c, n);
        else { update(d, c, c.customer(), c.rng.nextInt(ACCTS)); d.sync(); }
    }

    record Workload(String name, Op op, long ops) {}

    // ---- driver ----

    static double[] pct(long[] t) {
        long[] s = t.clone(); Arrays.sort(s);
        double[] q = new double[3]; double[] p = {0.5, 0.99, 0.999};
        for (int i = 0; i < 3; i++) q[i] = s.length == 0 ? 0 : s[(int) Math.min(s.length - 1, (long) (s.length * p[i]))] / 1000.0;
        return q;
    }

    /** Average CPU % of a container while the workload runs (docker stats, about once a second). */
    static final class CpuSampler extends Thread {
        final String container; volatile boolean stop; double sum; int n;
        CpuSampler(String container) { this.container = container; setDaemon(true); }
        public void run() {
            while (!stop) {
                try {
                    Process p = new ProcessBuilder("docker", "stats", "--no-stream", "--format", "{{.CPUPerc}}", container).redirectErrorStream(true).start();
                    String s = new String(p.getInputStream().readAllBytes()).trim().replace("%", "");
                    p.waitFor();
                    if (!stop && !s.isEmpty()) { sum += Double.parseDouble(s); n++; }
                } catch (Exception e) { return; }
            }
        }
        double avg() { return n == 0 ? Double.NaN : sum / n; }
    }

    static long processCpuNanos() {
        return ((com.sun.management.OperatingSystemMXBean) ManagementFactory.getOperatingSystemMXBean()).getProcessCpuTime();
    }

    interface Factory { Dli open(); }

    static void run(String target, String container, Factory f, long customers, int progs, Workload w, String round) throws Exception {
        CyclicBarrier start = new CyclicBarrier(progs + 1), end = new CyclicBarrier(progs + 1);
        long[][] lat = new long[progs][];
        Ctx[] ctx = new Ctx[progs];
        Thread[] th = new Thread[progs];
        Throwable[] err = new Throwable[1];
        for (int p = 0; p < progs; p++) {
            final int pp = p;
            th[p] = new Thread(() -> {
                try (Dli d = f.open()) {
                    Ctx c = new Ctx(customers, pp, progs, 1000L * w.name.hashCode() + pp);
                    ctx[pp] = c;
                    boolean sweep = w.name.equals("gn-sweep") || w.name.equals("batch-update");
                    long per = sweep ? 0 : Math.max(1, w.ops / progs);
                    List<Long> t = new ArrayList<>();
                    start.await();
                    if (w.name.equals("gn-sweep")) {
                        // This program's share: customers [lo, hi), GU to the first, GN until the next share's first.
                        long lo = customers * pp / progs, hi = customers * (pp + 1) / progs;
                        byte[] io = new byte[200];
                        long t0 = System.nanoTime();
                        c.rec(d.call("GU", io, ssa("CUSTOMER", "CUSTNO", cust(lo))), io);
                        t.add(System.nanoTime() - t0);
                        String stop = hi < customers ? cust(hi) : null;
                        while (true) {
                            t0 = System.nanoTime();
                            String st = d.call("GN", io);
                            t.add(System.nanoTime() - t0);
                            if (stop != null && st.endsWith("CUSTOMER") && new String(io, 0, 10, StandardCharsets.US_ASCII).equals(stop)) break;
                            if (c.rec(st, io).equals("GB")) break;
                        }
                    } else if (w.name.equals("batch-update")) {
                        // One program: GHN through every account, REPL each, a sync point every 1 000.
                        byte[] io = new byte[200];
                        long n = 0;
                        while (true) {
                            long t0 = System.nanoTime();
                            String st = c.rec(d.call("GHN", io, "ACCOUNT  "), io);
                            if (st.equals("GB")) break;
                            long bal = Long.parseLong(new String(io, 12, 15, StandardCharsets.US_ASCII)) + 1;
                            System.arraycopy(String.format("%015d", bal).getBytes(StandardCharsets.US_ASCII), 0, io, 12, 15);
                            c.rec(d.call("REPL", io), io);
                            if (++n % 1000 == 0) {
                                // A sync point resets the position: GU back to this account, then on.
                                d.sync();
                                String ak = new String(io, 0, 12, StandardCharsets.US_ASCII);
                                long an = Long.parseLong(ak.substring(1));
                                c.rec(d.call("GU", io, ssa("CUSTOMER", "CUSTNO", cust(an / ACCTS)), ssa("ACCOUNT", "ACCTNO", ak)), io);
                            }
                            t.add(System.nanoTime() - t0);
                        }
                        d.sync();
                    } else {
                        for (long n = 0; n < per; n++) {
                            long t0 = System.nanoTime();
                            w.op.run(d, c, n);
                            t.add(System.nanoTime() - t0);
                        }
                    }
                    d.sync();
                    lat[pp] = t.stream().mapToLong(Long::longValue).toArray();
                    end.await();
                } catch (Throwable e) {
                    err[0] = e;
                    start.reset(); end.reset();
                }
            });
            th[p].start();
        }
        CpuSampler cpu = container == null ? null : new CpuSampler(container);
        start.await();
        long cpu0 = processCpuNanos(), t0 = System.nanoTime();
        if (cpu != null) cpu.start();
        end.await();
        long wall = System.nanoTime() - t0, cpu1 = processCpuNanos();
        if (cpu != null) { cpu.stop = true; cpu.join(); }
        for (Thread t : th) t.join();
        if (err[0] != null) throw new RuntimeException(target + " " + w.name, err[0]);
        long ops = 0, calls = 0;
        List<Long> all = new ArrayList<>();
        StringBuilder crc = new StringBuilder();
        for (int p = 0; p < progs; p++) {
            ops += lat[p].length; calls += ctx[p].calls;
            for (long x : lat[p]) all.add(x);
            crc.append(p == 0 ? "" : ",").append(Long.toHexString(ctx[p].crc.getValue()));
        }
        double[] q = pct(all.stream().mapToLong(Long::longValue).toArray());
        double secs = wall / 1e9;
        double serverCpuUs = cpu == null ? Double.NaN : cpu.avg() / 100.0 * secs * 1e6 / ops;
        double clientCpuUs = (cpu1 - cpu0) / 1e3 / ops;
        System.out.printf(Locale.ROOT,
            "{\"round\":\"%s\",\"target\":\"%s\",\"workload\":\"%s\",\"programs\":%d,\"ops\":%d,\"calls\":%d,\"secs\":%.3f,\"ops_per_s\":%.1f,"
            + "\"p50_us\":%.1f,\"p99_us\":%.1f,\"p999_us\":%.1f,\"server_cpu_us_per_op\":%s,\"process_cpu_us_per_op\":%.1f,\"crc\":\"%s\"}%n",
            round, target, w.name, progs, ops, calls, secs, ops / secs, q[0], q[1], q[2],
            Double.isNaN(serverCpuUs) ? "null" : String.format(Locale.ROOT, "%.1f", serverCpuUs), clientCpuUs, crc);
    }

    static void loadOlivia(OliviaDbSystem sys, long customers) {
        try (DliProgram prog = sys.schedule("BANKPSB", Runtime.ASCII_LE)) {
            Pcb pcb = prog.pcb(1);
            for (long i = 0; i < customers; i++) {
                String cs = ssa("CUSTOMER", "CUSTNO", cust(i));
                check(pcb.call("ISRT", custData(i), "CUSTOMER ").code());
                for (int j = 0; j < ACCTS; j++) {
                    check(pcb.call("ISRT", acctData(i, j), cs, "ACCOUNT  ").code());
                    String as = ssa("ACCOUNT", "ACCTNO", acct(i, j));
                    for (int k = 0; k < TXNS; k++) check(pcb.call("ISRT", txnData(i, j, k), cs, as, "TXN      ").code());
                }
                if (i % 500 == 499) prog.sync();
            }
        }
    }

    static void check(String st) { if (!st.equals("  ")) throw new IllegalStateException("load: status " + st); }

    static void loadPg(HikariDataSource ds, long customers) throws Exception {
        try (Connection c = ds.getConnection()) {
            c.setAutoCommit(false);
            try (var s = c.createStatement()) {
                s.execute(new String(DliJdbc.class.getResourceAsStream("/schema.sql") == null
                    ? java.nio.file.Files.readAllBytes(Path.of(System.getProperty("bench.schema", "schema.sql")))
                    : DliJdbc.class.getResourceAsStream("/schema.sql").readAllBytes()));
            }
            try (PreparedStatement pc = c.prepareStatement("INSERT INTO customer VALUES (?, ?)");
                 PreparedStatement pa = c.prepareStatement("INSERT INTO account VALUES (?, ?, ?)");
                 PreparedStatement pt = c.prepareStatement("INSERT INTO txn VALUES (?, ?, ?, ?)")) {
                for (long i = 0; i < customers; i++) {
                    pc.setString(1, cust(i)); pc.setBytes(2, custData(i)); pc.addBatch();
                    for (int j = 0; j < ACCTS; j++) {
                        pa.setString(1, cust(i)); pa.setString(2, acct(i, j)); pa.setBytes(3, acctData(i, j)); pa.addBatch();
                        for (int k = 0; k < TXNS; k++) {
                            pt.setString(1, cust(i)); pt.setString(2, acct(i, j)); pt.setString(3, txn(i, j, k)); pt.setBytes(4, txnData(i, j, k)); pt.addBatch();
                        }
                    }
                    if (i % 1000 == 999 || i == customers - 1) { pc.executeBatch(); pa.executeBatch(); pt.executeBatch(); }
                }
            }
            c.commit();
            c.setAutoCommit(true);
            try (var s = c.createStatement()) { s.execute("VACUUM ANALYZE"); }
        }
    }

    /** Untimed: a GN pass over the whole database, so every target starts with warm caches. */
    static void warm(Dli d) {
        byte[] io = new byte[200];
        d.call("GU", io, ssa("CUSTOMER", "CUSTNO", cust(0)));
        while (!d.call("GN", io).startsWith("GB")) { }
        d.sync();
    }

    // usage: DliJdbc TARGET ROUND [--load] (env: BENCH_CUSTOMERS, BENCH_PROGRAMS, BENCH_PG_URL, BENCH_STORE, BENCH_LIB)
    public static void main(String[] a) throws Exception {
        String target = a[0], round = a[1];
        boolean load = a.length > 2 && a[2].equals("--load");
        long customers = Long.parseLong(System.getenv().getOrDefault("BENCH_CUSTOMERS", "50000"));
        int[] progs = Arrays.stream(System.getenv().getOrDefault("BENCH_PROGRAMS", "1 16").split(" ")).mapToInt(Integer::parseInt).toArray();
        long scale = Long.parseLong(System.getenv().getOrDefault("BENCH_OPS", "20000"));
        Workload[] ws = {
            new Workload("gu", DliJdbc::gu, 2 * scale),
            new Workload("gn-sweep", null, 0),
            new Workload("gnp-dossier", DliJdbc::dossier, scale / 2),
            new Workload("online-mix", DliJdbc::mix, scale),
            new Workload("batch-update", null, 0),
        };
        Factory f; String container; AutoCloseable owner;
        if (target.equals("pg")) {
            HikariConfig hc = new HikariConfig();
            hc.setJdbcUrl(System.getenv().getOrDefault("BENCH_PG_URL", "jdbc:postgresql://127.0.0.1:55433/bench?sslmode=require&user=bench&password=bench"));
            hc.setMaximumPoolSize(Arrays.stream(progs).max().getAsInt());
            HikariDataSource ds = new HikariDataSource(hc);
            if (load) { long t = System.nanoTime(); loadPg(ds, customers); System.err.printf("pg load %.1f s%n", (System.nanoTime() - t) / 1e9); }
            f = () -> new Jdbc(ds); container = "oliviadb-dlijdbc-pg"; owner = ds;
        } else {
            // olivia-server: the binding's client mode (OLIVIADB_DLI_SERVER and its key and CA in the environment).
            OliviaDbSystem sys = OliviaDbSystem.open(Path.of(System.getenv().getOrDefault("BENCH_STORE", "store")));
            sys.loadLibrary(Path.of(System.getenv().getOrDefault("BENCH_LIB", "lib")));
            if (load) { long t = System.nanoTime(); loadOlivia(sys, customers); System.err.printf("%s load %.1f s%n", target, (System.nanoTime() - t) / 1e9); }
            boolean server = target.equals("olivia-server");
            Path lib = Path.of(System.getenv().getOrDefault("BENCH_LIB", "lib"));
            // In process the programs share the one system that holds the store; through the
            // server each program connects on its own, as separate batch jobs or regions do.
            f = server ? () -> {
                OliviaDbSystem s = OliviaDbSystem.open(Path.of(System.getenv().getOrDefault("BENCH_STORE", "store")));
                s.loadLibrary(lib);
                return new Olivia(s, true);
            } : () -> new Olivia(sys);
            container = target.equals("olivia-server") ? "oliviadb-dlijdbc-db" : null; owner = sys;
        }
        try (Dli d = f.open()) { warm(d); }
        for (int n : progs) {
            for (Workload w : ws) {
                if (w.name.equals("batch-update") && n != 1) continue;
                run(target, container, f, customers, n, w, round);
            }
        }
        owner.close();
    }
}
