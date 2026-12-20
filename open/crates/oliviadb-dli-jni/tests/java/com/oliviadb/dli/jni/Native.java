// SPDX-License-Identifier: Apache-2.0
// The native methods of com.oliviadb.dli.jni.Native that LayoutJ and RecordsJ use, declared as the Java
// DL/I API declares them, loaded from the library the test built (system property
// oliviadb.jni). A method the library does not export fails with UnsatisfiedLinkError.
package com.oliviadb.dli.jni;

public final class Native {
    private Native() {}

    static {
        System.load(System.getProperty("oliviadb.jni"));
    }

    public static native String lastError();

    public static native long open(String dir, int sync);

    public static native void close(long sys);

    public static native int define(long sys, String source);

    public static native long schedule(long sys, String psb, int runtime);

    public static native int maskLen(long prog, int pcb);

    public static native int maskInit(long prog, int pcb, byte[] mask);

    public static native int call(long prog, int pcb, byte[] func, byte[] mask, byte[][] args);

    public static native int terminate(long prog);

    public static native long callLayout(long prog, int pcb, String json, int variant);

    public static native long replaceRecords(
            long sys, String dbd, String[] segments, byte[][] images, int runtime, int checkOnly);

    public static native Object[] exportRecords(long sys, String dbd);

    public static native long exportDatabase(long sys, String dbd, String path);

    public static native long importDatabase(long sys, String dbd, String path, int runtime);

    public static native long loadHdUnload(long sys, String dbd, byte[] data, int runtime);
}
