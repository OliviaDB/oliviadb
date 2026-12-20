      * SPDX-License-Identifier: MIT
      * ORDLOAD: loads the ORDERS database from a sequential file.
      * A record of type C is a CUSTOMER segment, a record of type O an
      * ORDER segment of the customer loaded last. Customers may come
      * in any order: the database keeps them in key sequence.
       IDENTIFICATION DIVISION.
       PROGRAM-ID. ORDLOAD.
       ENVIRONMENT DIVISION.
       INPUT-OUTPUT SECTION.
       FILE-CONTROL.
           SELECT INFILE ASSIGN TO INFILE
               ORGANIZATION IS LINE SEQUENTIAL.
       DATA DIVISION.
       FILE SECTION.
       FD  INFILE.
       01  IN-REC.
           05 IN-TYPE        PIC X.
           05 IN-DATA        PIC X(36).
       WORKING-STORAGE SECTION.
       01  ISRT-FUNC         PIC X(4) VALUE 'ISRT'.
       01  EOF-FLAG          PIC X VALUE 'N'.
           88 END-OF-INPUT   VALUE 'Y'.
       01  N-CUST            PIC 9(4) VALUE 0.
       01  N-ORD             PIC 9(4) VALUE 0.
       01  CUST-SSA          PIC X(9) VALUE 'CUSTOMER '.
       01  ORDER-SSA         PIC X(9) VALUE 'ORDER    '.
       01  CUST-QSSA.
           05 FILLER         PIC X(19) VALUE 'CUSTOMER(CUSTNO  = '.
           05 Q-CUSTNO       PIC X(6).
           05 FILLER         PIC X     VALUE ')'.
       01  CUST-IO.
           05 CUSTNO         PIC X(6).
           05 CNAME          PIC X(20).
           05 CITY           PIC X(10).
       01  ORDER-IO.
           05 ORDNO          PIC X(4).
           05 ODATE          PIC X(8).
           05 AMOUNT         PIC X(7).
           05 STATUS-CD      PIC X.
       LINKAGE SECTION.
       01  DBPCB.
           05 DBD-NAME       PIC X(8).
           05 SEG-LEVEL      PIC X(2).
           05 PCB-STATUS     PIC X(2).
           05 PROC-OPTIONS   PIC X(4).
           05 FILLER         PIC S9(5) COMP.
           05 SEG-NAME       PIC X(8).
           05 KEY-LENGTH     PIC S9(5) COMP.
           05 NUM-SENSEGS    PIC S9(5) COMP.
           05 KEY-FEEDBACK   PIC X(20).
       PROCEDURE DIVISION USING DBPCB.
       MAIN.
           OPEN INPUT INFILE
           PERFORM UNTIL END-OF-INPUT
               READ INFILE
                   AT END SET END-OF-INPUT TO TRUE
                   NOT AT END PERFORM LOAD-RECORD
               END-READ
           END-PERFORM
           CLOSE INFILE
           DISPLAY 'LOADED ' N-CUST ' CUSTOMERS, ' N-ORD ' ORDERS'
           GOBACK.
       LOAD-RECORD.
           EVALUATE IN-TYPE
               WHEN 'C'
                   MOVE IN-DATA TO CUST-IO
                   CALL 'CBLTDLI' USING ISRT-FUNC DBPCB CUST-IO
                                        CUST-SSA
                   PERFORM CHECK-STATUS
                   MOVE CUSTNO TO Q-CUSTNO
                   ADD 1 TO N-CUST
               WHEN 'O'
                   MOVE IN-DATA(1:20) TO ORDER-IO
                   CALL 'CBLTDLI' USING ISRT-FUNC DBPCB ORDER-IO
                                        CUST-QSSA ORDER-SSA
                   PERFORM CHECK-STATUS
                   ADD 1 TO N-ORD
               WHEN OTHER
                   DISPLAY 'BAD RECORD TYPE ' IN-TYPE
                   MOVE 16 TO RETURN-CODE
                   GOBACK
           END-EVALUATE.
       CHECK-STATUS.
           IF PCB-STATUS NOT = SPACES
               DISPLAY 'ISRT FAILED, STATUS ' PCB-STATUS
                       ' SEGMENT ' SEG-NAME
               MOVE 16 TO RETURN-CODE
               GOBACK
           END-IF.
