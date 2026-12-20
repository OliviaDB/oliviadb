<!-- SPDX-License-Identifier: Apache-2.0 -->
# opensource COBOL 4J: `CALL 'CBLTDLI'` on OliviaDB

[opensource COBOL 4J](https://github.com/opensourcecobol/opensourcecobol4j) (TOKYO SYSTEM HOUSE) compiles COBOL
to Java classes that run on a JVM. A program that makes DL/I calls with `CALL 'CBLTDLI'` can run
there on an OliviaDB store **without a change to the compiler or to the program**: the 4J run time finds a
called program as a Java class of that name, and OliviaDB's Java DL/I client (`oliviadb-dli`) comes with
a class `CBLTDLI` that makes the call on the scheduled PSB.

```mermaid
flowchart LR
  A["DLIDEMO.cbl"] -- cobj --> B["DLIDEMO.class"]
  B -- "CALL 'CBLTDLI'" --> C["com.oliviadb.cobol4j.CBLTDLI<br/>(COB_PACKAGE_PATH)"]
  C --> D["oliviadb-dli: Pcb.callArgs"]
  D --> E[("OliviaDB store")]
```

The code is the module `dli/oliviadb-cobol4j` of the
[Java repository](https://github.com/OliviaDB/oliviadb-java). It compiles against `libcobj.jar` of
opensource COBOL 4J (LGPL-3.0; it is not on Maven Central, so it is not bundled and the module is not
published): the module is built only when you name that jar.

## What you need

| Piece | Where from |
|---|---|
| `libcobj.jar` | the [release page](https://github.com/opensourcecobol/opensourcecobol4j/releases) (tested: v2.1.0-hotfix1) |
| `cobj`, the compiler | the release's source archive, built as its `README` says (`./configure`, `make`); the release has a Windows `cobj.exe` only. On macOS the `cobj` target builds with `make defaults.h && make -C lib && make -C cobj`. |
| `oliviadb-dli` and `oliviadb-cobol4j` | `mvn -f dli/pom.xml -Dlibcobj.jar=/path/libcobj.jar -pl oliviadb-cobol4j -am package` in the Java repository |
| a JDK 17 or later | the program runs on a JVM |

## Run a program

The program is an ordinary DL/I batch program: its `PROCEDURE DIVISION USING` lists the PCBs the PSB defines
(the I/O PCB first, as for a PSB with `CMPAT=YES`), and it ends with `GOBACK` (`STOP RUN` of 4J ends the JVM at once, so
the changes would not be committed).

```cobol
       LINKAGE SECTION.
       01  IO-PCB              PIC X(100).
       01  DB-PCB.
           05  DBD-NAME        PIC X(8).
           05  SEG-LEVEL       PIC X(2).
           05  STATUS-CODE     PIC X(2).
       PROCEDURE DIVISION USING IO-PCB DB-PCB.
           CALL 'CBLTDLI' USING GU-FUNC DB-PCB IO-AREA SSA-C2.
           DISPLAY 'GU C00002 STATUS=[' STATUS-CODE '] ' IO-CNAME.
           GOBACK.
```

Compile it, and run it with the launcher `com.oliviadb.cobol4j.Runner`: it opens the store, defines the DBDs and
PSBs of a library directory, schedules the PSB (ASCII data, big-endian binary items, as 4J stores them),
calls the program with the PCBs, and commits when it returns.

```sh
cobj -B "-cp libcobj.jar" -o classes DLIDEMO.cbl
COB_PACKAGE_PATH=com.oliviadb.cobol4j \
java --enable-native-access=ALL-UNNAMED -Doliviadb.jni.lib=liboliviadb_dli_jni.dylib \
  -cp libcobj.jar:oliviadb-dli.jar:oliviadb-cobol4j.jar:classes \
  com.oliviadb.cobol4j.Runner STORE LIBRARY READPSB DLIDEMO
```

`COB_PACKAGE_PATH` names the package of `CBLTDLI`; the launcher reads it, because the 4J run time does not read
it by itself unless the program's start does. The exit status is the program's `RETURN-CODE`.

## What the class does

* It finds the PCB of a call by the storage the program passes (the one it was given in `USING`); any other
  second argument is refused with an error that says so.
* The I/O area and the SSAs are read from the storage's backing array and written back after the call; an
  item of level 01 is exact (an SSA that is part of a larger group would run on to its end, so keep each SSA
  a level 01 item). A database call's I/O area is cut to the largest segment of the PSB.
* The status codes, the segment name and the key feedback are in the PCB as IMS leaves them.

## Not covered

AIBTDLI and the AIB, `CALL 'CEETDLI'` and `ENTRY 'DLITCBL'` are not provided; nor are the system service calls
(`CHKP`, `XRST`, `ROLB`, ...) tested through this class: they pass the program's areas as the storage holds them,
and 4J does not tell the class their lengths. The class works in process (the JNI library), not against
a DL/I server.

!!! agent "Ask your agent"
    Using the oliviadb-dli Java client, take the COBOL program I name, compile it with cobj, and run it with
    com.oliviadb.cobol4j.Runner on a copy of my store. Report each DL/I status the program shows and compare
    the store before and after.
