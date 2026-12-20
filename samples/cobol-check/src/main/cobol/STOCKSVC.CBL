       IDENTIFICATION DIVISION.
       PROGRAM-ID. STOCKSVC.
       DATA DIVISION.
       WORKING-STORAGE SECTION.
       01  GU-FUNC           PIC X(4) VALUE 'GU  '.
       01  ISRT-FUNC         PIC X(4) VALUE 'ISRT'.
       01  ITEM-SSA          PIC X(9) VALUE 'ITEM     '.
       01  ITEM-Q.
           05 FILLER         PIC X(19) VALUE 'ITEM    (ITEMNO  = '.
           05 Q-ITEMNO       PIC X(6).
           05 FILLER         PIC X     VALUE ')'.
       01  WS-ITEMNO         PIC X(6).
       01  WS-FOUND          PIC X VALUE 'N'.
       01  ITEM-IO.
           05 ITEMNO         PIC X(6).
           05 DESCR          PIC X(14).
       LINKAGE SECTION.
       01  DBPCB.
           05 DBD-NAME       PIC X(8).
           05 SEG-LEVEL      PIC X(2).
           05 PCB-STATUS     PIC X(2).
           05 FILLER         PIC X(28).
       PROCEDURE DIVISION USING DBPCB.
       MAIN.
           PERFORM GET-ITEM
           GOBACK.
       GET-ITEM.
           MOVE WS-ITEMNO TO Q-ITEMNO
           CALL 'CBLTDLI' USING GU-FUNC DBPCB ITEM-IO ITEM-Q
           IF PCB-STATUS = SPACES MOVE 'Y' TO WS-FOUND
           ELSE MOVE 'N' TO WS-FOUND END-IF.
       ADD-ITEM.
           CALL 'CBLTDLI' USING ISRT-FUNC DBPCB ITEM-IO ITEM-SSA.
