// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
// tests/c/layout.c of oliviadb-dli-ffi through the JNI binding (Native.callLayout, C ABI 16
// oliviadb_call_layout): the same database, layout and calls, in process (args[0] a store
// directory) and in client mode (OLIVIADB_DLI_SERVER), so the harness reads the same store
// afterwards. Prints "ok" and exits 0 when every check holds.
import com.oliviadb.dli.jni.Native;
import java.nio.charset.StandardCharsets;

public final class LayoutJ {
    static final String DBD = "         DBD   NAME=LAYDB,ACCESS=(HIDAM,VSAM)\n"
            + "         SEGM  NAME=ACCT,PARENT=0,BYTES=16\n"
            + "         FIELD NAME=(ACCTNO,SEQ,U),BYTES=6,START=1\n"
            + "         DBDGEN\n         FINISH\n         END\n";
    static final String PSB = "         PCB   TYPE=DB,DBDNAME=LAYDB,PROCOPT=A,KEYLEN=6\n"
            + "         SENSEG NAME=ACCT,PARENT=0\n"
            + "         PSBGEN LANG=COBOL,PSBNAME=LAYPSB\n         END\n";
    static final String LAYOUT = "{\"fields\":[{\"encoding\":\"char(819)\",\"length\":6,\"name\":\"ACCTNO\",\"number\":1,\"offset\":0},"
            + "{\"encoding\":\"char(819)\",\"length\":10,\"name\":\"BAL\",\"number\":2,\"offset\":6}],"
            + "\"length\":16,\"node_type\":\"ACCT\",\"source\":{\"kind\":\"copybook\",\"name\":\"ACCTREC\","
            + "\"text\":\"       01 ACCT-REC.\\n          05 ACCTNO PIC X(6).\\n          05 BAL    PIC X(10).\\n\"},"
            + "\"variants\":[]}";
    static final String NOSEG = "{\"fields\":[],\"length\":4,\"node_type\":\"NOSUCH\",\"variants\":[]}";
    static int fails = 0;

    static void check(boolean c, String msg) {
        if (!c) {
            System.out.println("FAIL: " + msg + " (" + Native.lastError() + ")");
            fails++;
        }
    }

    static byte[] b(String s) {
        return s.getBytes(StandardCharsets.US_ASCII);
    }

    public static void main(String[] args) {
        long s = Native.open(args[0], 1);
        check(s != 0, "open");
        if (s == 0) System.exit(1);
        check(Native.define(s, DBD) == 0 && Native.define(s, PSB) == 0, "define");
        long p = Native.schedule(s, "LAYPSB", 1);
        check(p != 0, "schedule");
        if (p == 0) System.exit(1);
        byte[] mask = new byte[Native.maskLen(p, 1)];
        check(Native.maskInit(p, 1, mask) == 0, "mask");
        check(Native.callLayout(p, 1, LAYOUT, -1) == 1, "the first layout is number 1");
        check(Native.callLayout(p, 2, LAYOUT, -1) == -1, "no PCB 2");
        check(Native.callLayout(p, 1, NOSEG, -1) == -1, "no segment NOSUCH");
        check(Native.call(p, 1, b("ISRT"), mask, new byte[][] {b("A00001100       "), b("ACCT     ")}) == 0, "ISRT 1");
        check(Native.callLayout(p, 1, LAYOUT, -1) == 1, "the same layout, the same number");
        check(Native.call(p, 1, b("ISRT"), mask, new byte[][] {b("A00002200       "), b("ACCT     ")}) == 0, "ISRT 2");
        check(Native.call(p, 1, b("ISRT"), mask, new byte[][] {b("A00003300       "), b("ACCT     ")}) == 0, "ISRT 3");
        check(Native.terminate(p) == 0, "terminate");
        Native.close(s);
        if (fails == 0) System.out.println("ok");
        System.exit(fails == 0 ? 0 : 1);
    }
}
