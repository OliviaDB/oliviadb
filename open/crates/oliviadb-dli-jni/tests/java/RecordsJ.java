// SPDX-License-Identifier: Apache-2.0
// The JNI binding's replaceRecords and exportRecords (C ABI 20, oliviadb_replace_records and
// oliviadb_export_records): a database set to a given content in one call, read back in
// hierarchic sequence, validation only with checkOnly, and a bad input that leaves the old
// content. Prints "ok" or exits 1 with the first difference. usage: RecordsJ <store directory>
import com.oliviadb.dli.jni.Native;
import java.nio.charset.StandardCharsets;

public final class RecordsJ {
    static final String DBD = "         DBD   NAME=RECDB,ACCESS=(HIDAM,VSAM)\n"
            + "         SEGM  NAME=ROOT,PARENT=0,BYTES=10\n"
            + "         FIELD NAME=(RKEY,SEQ,U),BYTES=4,START=1,TYPE=C\n"
            + "         SEGM  NAME=CHILD,PARENT=ROOT,BYTES=6\n"
            + "         FIELD NAME=(CKEY,SEQ,U),BYTES=2,START=1,TYPE=C\n"
            + "         DBDGEN\n         FINISH\n         END\n";
    static final int ASCII_BE = 1;

    static byte[] b(String s) {
        return s.getBytes(StandardCharsets.ISO_8859_1);
    }

    static void check(boolean ok, String what) {
        if (!ok) {
            System.out.println("FAIL: " + what + " (" + Native.lastError() + ")");
            System.exit(1);
        }
    }

    static String show(Object[] a) {
        StringBuilder sb = new StringBuilder();
        for (int i = 0; i < a.length; i += 2) {
            sb.append(a[i]).append('=').append(new String((byte[]) a[i + 1], StandardCharsets.ISO_8859_1)).append(';');
        }
        return sb.toString();
    }

    public static void main(String[] args) {
        long sys = Native.open(args[0], 1);
        check(sys != 0, "open");
        check(Native.define(sys, DBD) == 0, "define");
        String[] names = {"ROOT", "CHILD", "CHILD", "ROOT"};
        byte[][] images = {b("K001first "), b("01aaaa"), b("02bbbb"), b("K002second")};
        
        check(Native.replaceRecords(sys, "RECDB", names, images, ASCII_BE, 1) == 4, "check only counts the segments");
        Object[] none = Native.exportRecords(sys, "RECDB");
        check(none != null && none.length == 0, "check only wrote nothing");
        check(Native.replaceRecords(sys, "RECDB", names, images, ASCII_BE, 0) == 4, "replace");
        Object[] got = Native.exportRecords(sys, "RECDB");
        String want = "ROOT=K001first ;CHILD=01aaaa;CHILD=02bbbb;ROOT=K002second;";
        check(got != null && show(got).equals(want), "export gives hierarchic sequence: " + (got == null ? null : show(got)));
        // A duplicate key is refused with the old content left.
        String[] dupNames = {"ROOT", "ROOT"};
        byte[][] dup = {b("K009x     "), b("K009y     ")};
        check(Native.replaceRecords(sys, "RECDB", dupNames, dup, ASCII_BE, 0) == -1, "a duplicate key is refused");
        check(show(Native.exportRecords(sys, "RECDB")).equals(want), "the old content is left");
        // The arrays must have the same length, and no element may be null.
        check(Native.replaceRecords(sys, "RECDB", names, new byte[][] {b("K001first ")}, ASCII_BE, 0) == -1, "lengths differ");
        check(Native.replaceRecords(sys, "RECDB", new String[] {"ROOT"}, new byte[][] {null}, ASCII_BE, 0) == -1, "a null image");
        check(Native.exportRecords(sys, "NOSUCHDB") == null, "an unknown database");
        // A replacement with no segments empties the database.
        check(Native.replaceRecords(sys, "RECDB", new String[0], new byte[0][], ASCII_BE, 0) == 0, "replace by nothing");
        check(Native.exportRecords(sys, "RECDB").length == 0, "empty");
        // Unload file: export (oliviadb_export), empty, import (oliviadb_import).
        check(Native.replaceRecords(sys, "RECDB", names, images, ASCII_BE, 0) == 4, "replace again");
        String file = args[0] + ".unload";
        check(Native.exportDatabase(sys, "RECDB", file) == 4, "export database");
        // Into a second, empty store with the same DBD.
        long sys2 = Native.open(args[0] + "-second", 1);
        check(sys2 != 0, "open second");
        check(Native.define(sys2, DBD) == 0, "define second");
        check(Native.importDatabase(sys2, "RECDB", file, ASCII_BE) == 4, "import database");
        Object[] back = Native.exportRecords(sys2, "RECDB");
        check(back != null && show(back).equals(want), "import gives the exported content: " + (back == null ? null : show(back)));
        Native.close(sys2);
        // Import into a database that was emptied by a replacement is refused (it used to answer the count with nothing visible).
        check(Native.replaceRecords(sys, "RECDB", new String[0], new byte[0][], ASCII_BE, 0) == 0, "empty again");
        check(Native.importDatabase(sys, "RECDB", file, ASCII_BE) == -1, "import into the emptied database is refused");
        check(Native.lastError().contains("tombstones"), "the error names the deleted keys: " + Native.lastError());
        check(Native.exportRecords(sys, "RECDB").length == 0, "and leaves it empty");
        check(Native.exportDatabase(sys, "NOSUCHDB", file) == -1, "export of an unknown database");
        check(Native.importDatabase(sys, "RECDB", args[0] + ".missing", ASCII_BE) == -1, "import of a missing file");
        // HD unload data sets need the Enterprise extension: without it the call fails and says so.
        check(Native.loadHdUnload(sys, "RECDB", new byte[] {0, 4, 0, 0}, ASCII_BE) == -1, "no extension");
        check(Native.lastError().contains("oliviadb_load_hd_unload"), "the error names the call: " + Native.lastError());
        Native.close(sys);
        System.out.println("ok");
    }
}
