      * SPDX-License-Identifier: MIT
      * STOCKDEM: a DL/I program that is also its own region
      * controller. It opens the store, schedules the PSB, makes the
      * DL/I calls and commits, all with CALL: oliviadb_* routines
      * and CBLTDLI are found at run time in the library that
      * runtime.cfg (COB_PRE_LOAD) preloads, or are linked in
      * statically (cobc -K).
       IDENTIFICATION DIVISION.
       PROGRAM-ID. STOCKDEM.
       DATA DIVISION.
       WORKING-STORAGE SECTION.
      * The names the C routines read end with a zero byte.
       01  STORE-DIR.
           05 FILLER         PIC X(5)  VALUE 'store'.
           05 FILLER         PIC X     VALUE X'00'.
       01  LIB-DIR.
           05 FILLER         PIC X(3)  VALUE 'lib'.
           05 FILLER         PIC X     VALUE X'00'.
       01  PSB-NAME.
           05 FILLER         PIC X(8)  VALUE 'STOCKPSB'.
           05 FILLER         PIC X     VALUE X'00'.
       01  SYS-PTR           USAGE POINTER.
       01  PROG-PTR          USAGE POINTER.
       01  PCB-PTR           USAGE POINTER.
       01  RC                PIC S9(9) COMP-5.
       01  GU-FUNC           PIC X(4) VALUE 'GU  '.
       01  GN-FUNC           PIC X(4) VALUE 'GN  '.
       01  GHU-FUNC          PIC X(4) VALUE 'GHU '.
       01  ISRT-FUNC         PIC X(4) VALUE 'ISRT'.
       01  REPL-FUNC         PIC X(4) VALUE 'REPL'.
       01  DLET-FUNC         PIC X(4) VALUE 'DLET'.
       01  ITEM-SSA          PIC X(9) VALUE 'ITEM     '.
       01  BIN-SSA           PIC X(9) VALUE 'BIN      '.
       01  ITEM-Q.
           05 FILLER         PIC X(19) VALUE 'ITEM    (ITEMNO  = '.
           05 Q-ITEMNO       PIC X(6).
           05 FILLER         PIC X     VALUE ')'.
       01  FUNC-TEXT         PIC X(4).
       01  IO-AREA           PIC X(20).
       01  ITEM-IO.
           05 ITEMNO         PIC X(6).
           05 DESCR          PIC X(14).
       01  BIN-IO.
           05 BINLOC         PIC X(4).
           05 QTY            PIC X(6).
       LINKAGE SECTION.
       01  DBPCB.
           05 DBD-NAME       PIC X(8).
           05 SEG-LEVEL      PIC X(2).
           05 PCB-STATUS     PIC X(2).
           05 FILLER         PIC X(8).
           05 SEG-NAME       PIC X(8).
           05 FILLER         PIC X(8).
       PROCEDURE DIVISION.
       MAIN.
           CALL 'oliviadb_open' USING BY REFERENCE STORE-DIR
                BY VALUE 1 RETURNING SYS-PTR
           IF SYS-PTR = NULL PERFORM FAIL END-IF
           CALL 'oliviadb_load_library' USING BY VALUE SYS-PTR
                BY REFERENCE LIB-DIR RETURNING RC
           IF RC NOT = 0 PERFORM FAIL END-IF
      *    1 = OLIVIADB_RUNTIME_ASCII_BE: ASCII data, big-endian binary.
           CALL 'oliviadb_schedule' USING BY VALUE SYS-PTR
                BY REFERENCE PSB-NAME BY VALUE 1 RETURNING PROG-PTR
           IF PROG-PTR = NULL PERFORM FAIL END-IF
           CALL 'oliviadb_set_current' USING BY VALUE PROG-PTR
           CALL 'oliviadb_pcb_address' USING BY VALUE PROG-PTR
                BY VALUE 1 RETURNING PCB-PTR
           SET ADDRESS OF DBPCB TO PCB-PTR
           PERFORM WORK
           CALL 'oliviadb_terminate' USING BY VALUE PROG-PTR
                RETURNING RC
           CALL 'oliviadb_close' USING BY VALUE SYS-PTR
      *    oliviadb_close returns nothing (void): a CALL without
      *    RETURNING leaves whatever the return register held in
      *    RETURN-CODE, so the run sets its own exit code.
           MOVE 0 TO RETURN-CODE
           STOP RUN.
       WORK.
      *    Two items, each with a bin.
           MOVE 'I00001BOLT          ' TO ITEM-IO
           CALL 'CBLTDLI' USING ISRT-FUNC DBPCB ITEM-IO ITEM-SSA
           MOVE 'ISRT' TO FUNC-TEXT
           PERFORM SHOW-STATUS
           MOVE 'I00001' TO Q-ITEMNO
           MOVE 'A1  000010' TO BIN-IO
           CALL 'CBLTDLI' USING ISRT-FUNC DBPCB BIN-IO ITEM-Q BIN-SSA
           MOVE 'ISRT' TO FUNC-TEXT
           PERFORM SHOW-STATUS
           MOVE 'I00002NUT           ' TO ITEM-IO
           CALL 'CBLTDLI' USING ISRT-FUNC DBPCB ITEM-IO ITEM-SSA
           MOVE 'ISRT' TO FUNC-TEXT
           PERFORM SHOW-STATUS
           MOVE 'I00002' TO Q-ITEMNO
           MOVE 'B2  000005' TO BIN-IO
           CALL 'CBLTDLI' USING ISRT-FUNC DBPCB BIN-IO ITEM-Q BIN-SSA
           MOVE 'ISRT' TO FUNC-TEXT
           PERFORM SHOW-STATUS
      *    GU by key, then GN through the rest of the database.
           MOVE 'I00001' TO Q-ITEMNO
           CALL 'CBLTDLI' USING GU-FUNC DBPCB IO-AREA ITEM-Q
           MOVE 'GU' TO FUNC-TEXT
           PERFORM SHOW-SEGMENT
           MOVE 'I00009' TO Q-ITEMNO
           CALL 'CBLTDLI' USING GU-FUNC DBPCB IO-AREA ITEM-Q
           MOVE 'GU' TO FUNC-TEXT
           PERFORM SHOW-STATUS
           MOVE 'I00001' TO Q-ITEMNO
           CALL 'CBLTDLI' USING GU-FUNC DBPCB IO-AREA ITEM-Q
           PERFORM SCAN-FORWARD
      *    Replace the description of I00002.
           MOVE 'I00002' TO Q-ITEMNO
           CALL 'CBLTDLI' USING GHU-FUNC DBPCB ITEM-IO ITEM-Q
           MOVE 'HEX NUT' TO DESCR
           CALL 'CBLTDLI' USING REPL-FUNC DBPCB ITEM-IO
           MOVE 'REPL' TO FUNC-TEXT
           PERFORM SHOW-STATUS
           CALL 'CBLTDLI' USING GU-FUNC DBPCB IO-AREA ITEM-Q
           MOVE 'GU' TO FUNC-TEXT
           PERFORM SHOW-SEGMENT
      *    Delete I00001; its bin goes with it.
           MOVE 'I00001' TO Q-ITEMNO
           CALL 'CBLTDLI' USING GHU-FUNC DBPCB ITEM-IO ITEM-Q
           CALL 'CBLTDLI' USING DLET-FUNC DBPCB ITEM-IO
           MOVE 'DLET' TO FUNC-TEXT
           PERFORM SHOW-STATUS
           CALL 'CBLTDLI' USING GU-FUNC DBPCB IO-AREA ITEM-Q
           MOVE 'GU' TO FUNC-TEXT
           PERFORM SHOW-STATUS
           MOVE 'I00002' TO Q-ITEMNO
           CALL 'CBLTDLI' USING GU-FUNC DBPCB IO-AREA ITEM-Q
           PERFORM SCAN-FORWARD.
       SCAN-FORWARD.
           PERFORM UNTIL PCB-STATUS = 'GB'
               MOVE SPACES TO IO-AREA
               CALL 'CBLTDLI' USING GN-FUNC DBPCB IO-AREA
               IF PCB-STATUS = 'GB'
           MOVE 'GN' TO FUNC-TEXT
                   PERFORM SHOW-STATUS
               ELSE
           MOVE 'GN' TO FUNC-TEXT
                   PERFORM SHOW-SEGMENT
               END-IF
           END-PERFORM.
       SHOW-SEGMENT.
           DISPLAY FUNC-TEXT '   [' PCB-STATUS '] ' SEG-NAME ' '
                   IO-AREA.
       SHOW-STATUS.
           DISPLAY FUNC-TEXT '   [' PCB-STATUS ']'.
       FAIL.
           DISPLAY 'DL/I host call failed'
           MOVE 16 TO RETURN-CODE
           STOP RUN.
