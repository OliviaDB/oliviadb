// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
// The native methods of com.oliviadb.dli.jni.Native that LayoutJ uses, declared as the Java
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
}
