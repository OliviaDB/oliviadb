       IDENTIFICATION DIVISION.
       PROGRAM-ID. DLIPGM.
      * RETURN-CODE after DL/I calls: IMS's COBOL interface routine does not return the status
      * code as its result, and GnuCOBOL stores a called routine's result in RETURN-CODE.
       DATA DIVISION.
       WORKING-STORAGE SECTION.
       01  PARMCT     PIC S9(9) COMP VALUE 4.
       01  GU-FUNC    PIC X(4) VALUE 'GU  '.
       01  REC-Q.
           05 FILLER  PIC X(19) VALUE 'REC     (RKEY    = '.
           05 Q-KEY   PIC X(4) VALUE 'K999'.
           05 FILLER  PIC X     VALUE ')'.
       01  REC-IO     PIC X(20).
       LINKAGE SECTION.
       01  DBPCB.
           05 DBD-NAME   PIC X(8).
           05 SEG-LEVEL  PIC X(2).
           05 STATUS-CD  PIC X(2).
           05 FILLER     PIC X(28).
       PROCEDURE DIVISION USING DBPCB.
           CALL 'CBLTDLI' USING GU-FUNC DBPCB REC-IO REC-Q
           DISPLAY 'GU ' STATUS-CD ' RC ' RETURN-CODE
           CALL 'CBLTDLI' USING PARMCT GU-FUNC DBPCB REC-IO REC-Q
           DISPLAY 'GU ' STATUS-CD ' RC ' RETURN-CODE
           GOBACK.
