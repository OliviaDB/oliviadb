// SPDX-License-Identifier: Apache-2.0
// ISRT with command code D on the first SSA only, through the JNI binding: every segment of
// the path is inserted and comes back under its parent (IMS Application Programming APIs,
// "D command code"). Prints "ok" or exits 1. usage: PathInsertJ <store directory>
import com.oliviadb.dli.jni.Native;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;

public final class PathInsertJ {
    static byte[] b(String s) {
        return s.getBytes(StandardCharsets.ISO_8859_1);
    }

    static void check(boolean ok, String what) {
        if (!ok) {
            System.out.println("FAIL: " + what + " (" + Native.lastError() + ")");
            System.exit(1);
        }
    }

    public static void main(String[] args) {
        long sys = Native.open(args[0], 1);
        check(sys != 0, "open");
        StringBuilder dbd = new StringBuilder("         DBD   NAME=PATHDB,ACCESS=(HIDAM,VSAM)\n");
        StringBuilder psb = new StringBuilder("         PCB   TYPE=DB,DBDNAME=PATHDB,PROCOPT=AP,KEYLEN=12\n");
        for (int n = 1; n <= 3; n++) {
            String parent = n == 1 ? "0" : "S0" + (n - 1);
            dbd.append("         SEGM  NAME=S0" + n + ",PARENT=" + parent + ",BYTES=8\n");
            dbd.append("         FIELD NAME=(K0" + n + ",SEQ,U),BYTES=4,START=1\n");
            psb.append("         SENSEG NAME=S0" + n + ",PARENT=" + parent + "\n");
        }
        dbd.append("         DBDGEN\n         FINISH\n         END\n");
        psb.append("         PSBGEN LANG=COBOL,PSBNAME=PATHPSB,CMPAT=YES\n         END\n");
        check(Native.define(sys, dbd.toString()) == 0, "define DBD");
        check(Native.define(sys, psb.toString()) == 0, "define PSB");
        long prog = Native.schedule(sys, "PATHPSB", 1);
        check(prog != 0, "schedule");
        byte[] mask = new byte[Native.maskLen(prog, 1)];
        Native.maskInit(prog, 1, mask);
        byte[][] insert = {b("A001aaaaB002bbbbC003cccc"), b("S01     *D "), b("S02      "), b("S03      ")};
        check(Native.call(prog, 1, b("ISRT"), mask, insert) >= 0 && mask[10] == ' ' && mask[11] == ' ', "path insert");
        String[] want = {"A001aaaa", "B002bbbb", "C003cccc"};
        for (int i = 0; i < 3; i++) {
            byte[][] gn = {new byte[24], b(i == 0 ? "S01     (K01     = A001)" : "S0" + (i + 1) + "      ")};
            check(Native.call(prog, 1, b(i == 0 ? "GU  " : "GNP "), mask, gn) >= 0 && mask[10] == ' ', "get " + i);
            check(new String(Arrays.copyOf(gn[0], 8), StandardCharsets.ISO_8859_1).equals(want[i]), "data " + i);
        }
        check(Native.terminate(prog) == 0, "terminate");
        Native.close(sys);
        System.out.println("ok");
    }
}
