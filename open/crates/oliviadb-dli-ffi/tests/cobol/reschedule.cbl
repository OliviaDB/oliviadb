       IDENTIFICATION DIVISION.
       PROGRAM-ID. DLIPGM.
      * As backout.cbl, but each unit of work ends by closing the store and scheduling the PSB
      * again on a new one (a C function called from COBOL), with no argument count on the
      * DL/I calls (OliviaDB/oliviadb#663: the second ISRT gave status AC).
       DATA DIVISION.
       WORKING-STORAGE SECTION.
       01  PCB-PTR    USAGE POINTER.
       01  ISRT-FUNC  PIC X(4) VALUE 'ISRT'.
       01  REC-SSA    PIC X(9) VALUE 'REC      '.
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
           CALL 'OLVRESCHED' USING PCB-PTR
           SET ADDRESS OF DBPCB TO PCB-PTR
           MOVE 'K001first' TO REC-IO
           CALL 'CBLTDLI' USING ISRT-FUNC DBPCB REC-IO REC-SSA
           DISPLAY 'ISRT ' STATUS-CD
           CALL 'OLVRESCHED' USING PCB-PTR
           SET ADDRESS OF DBPCB TO PCB-PTR
           CALL 'CBLTDLI' USING ISRT-FUNC DBPCB REC-IO REC-SSA
           DISPLAY 'ISRT ' STATUS-CD
           GOBACK.
