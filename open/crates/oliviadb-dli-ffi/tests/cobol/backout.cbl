       IDENTIFICATION DIVISION.
       PROGRAM-ID. DLIPGM.
      * Several units of work in one process, no argument count on the DL/I calls: a unit is
      * backed out (a call of the host's C function OLVBKO) and the next one goes on.
       DATA DIVISION.
       WORKING-STORAGE SECTION.
       01  GU-FUNC    PIC X(4) VALUE 'GU  '.
       01  ISRT-FUNC  PIC X(4) VALUE 'ISRT'.
       01  REC-SSA    PIC X(9) VALUE 'REC      '.
       01  REC-Q.
           05 FILLER  PIC X(19) VALUE 'REC     (RKEY    = '.
           05 Q-KEY   PIC X(4).
           05 FILLER  PIC X     VALUE ')'.
       01  REC-IO     PIC X(20).
       LINKAGE SECTION.
       01  DBPCB.
           05 DBD-NAME   PIC X(8).
           05 SEG-LEVEL  PIC X(2).
           05 STATUS-CD  PIC X(2).
           05 FILLER     PIC X(28).
       PROCEDURE DIVISION USING DBPCB.
           MOVE 'K001first' TO REC-IO
           CALL 'CBLTDLI' USING ISRT-FUNC DBPCB REC-IO REC-SSA
           DISPLAY 'ISRT ' STATUS-CD
           CALL 'OLVBKO'
           MOVE 'K001' TO Q-KEY
           CALL 'CBLTDLI' USING GU-FUNC DBPCB REC-IO REC-Q
           DISPLAY 'GU   ' STATUS-CD
           MOVE 'K002second' TO REC-IO
           CALL 'CBLTDLI' USING ISRT-FUNC DBPCB REC-IO REC-SSA
           DISPLAY 'ISRT ' STATUS-CD
           CALL 'OLVBKO'
           MOVE 'K003third' TO REC-IO
           CALL 'CBLTDLI' USING ISRT-FUNC DBPCB REC-IO REC-SSA
           DISPLAY 'ISRT ' STATUS-CD
           MOVE 'K003' TO Q-KEY
           CALL 'CBLTDLI' USING GU-FUNC DBPCB REC-IO REC-Q
           DISPLAY 'GU   ' STATUS-CD ' ' REC-IO
           GOBACK.
