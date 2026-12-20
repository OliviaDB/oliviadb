      * SPDX-License-Identifier: MIT
      * ORDRPT: prints every customer with its orders and totals.
      * GN walks the hierarchy: a CUSTOMER, then its ORDERs in key
      * order (GNP stays inside the customer), then the next one.
       IDENTIFICATION DIVISION.
       PROGRAM-ID. ORDRPT.
       DATA DIVISION.
       WORKING-STORAGE SECTION.
       01  GN-FUNC           PIC X(4) VALUE 'GN  '.
       01  GNP-FUNC          PIC X(4) VALUE 'GNP '.
       01  CUST-SSA          PIC X(9) VALUE 'CUSTOMER '.
       01  ORDER-SSA         PIC X(9) VALUE 'ORDER    '.
       01  CUST-TOTAL        PIC 9(7)V99 VALUE 0.
       01  GRAND-TOTAL       PIC 9(7)V99 VALUE 0.
       01  N-CUST            PIC 9(4) VALUE 0.
       01  N-ORD             PIC 9(4) VALUE 0.
       01  EDIT-AMOUNT       PIC Z(6)9.99.
       01  EDIT-TOTAL        PIC Z(6)9.99.
       01  CUST-IO.
           05 CUSTNO         PIC X(6).
           05 CNAME          PIC X(20).
           05 CITY           PIC X(10).
       01  ORDER-IO.
           05 ORDNO          PIC X(4).
           05 ODATE          PIC X(8).
           05 AMOUNT         PIC 9(5)V99.
           05 STATUS-CD      PIC X.
       LINKAGE SECTION.
       01  DBPCB.
           05 DBD-NAME       PIC X(8).
           05 SEG-LEVEL      PIC X(2).
           05 PCB-STATUS     PIC X(2).
           05 FILLER         PIC X(28).
       PROCEDURE DIVISION USING DBPCB.
       MAIN.
           CALL 'CBLTDLI' USING GN-FUNC DBPCB CUST-IO CUST-SSA
           PERFORM UNTIL PCB-STATUS NOT = SPACES
               PERFORM ONE-CUSTOMER
               CALL 'CBLTDLI' USING GN-FUNC DBPCB CUST-IO CUST-SSA
           END-PERFORM
           IF PCB-STATUS NOT = 'GB'
               DISPLAY 'GN FAILED, STATUS ' PCB-STATUS
               MOVE 16 TO RETURN-CODE
               GOBACK
           END-IF
           MOVE GRAND-TOTAL TO EDIT-TOTAL
           DISPLAY 'CUSTOMERS ' N-CUST ' ORDERS ' N-ORD
                   ' TOTAL ' EDIT-TOTAL
           GOBACK.
       ONE-CUSTOMER.
           ADD 1 TO N-CUST
           MOVE 0 TO CUST-TOTAL
           DISPLAY 'CUSTOMER ' CUSTNO ' ' CNAME ' ' CITY
           CALL 'CBLTDLI' USING GNP-FUNC DBPCB ORDER-IO ORDER-SSA
           PERFORM UNTIL PCB-STATUS NOT = SPACES
               ADD 1 TO N-ORD
               ADD AMOUNT TO CUST-TOTAL
               MOVE AMOUNT TO EDIT-AMOUNT
               DISPLAY '  ORDER ' ORDNO ' ' ODATE ' ' EDIT-AMOUNT
                       ' ' STATUS-CD
               CALL 'CBLTDLI' USING GNP-FUNC DBPCB ORDER-IO
                                    ORDER-SSA
           END-PERFORM
           IF PCB-STATUS NOT = 'GE'
               DISPLAY 'GNP FAILED, STATUS ' PCB-STATUS
               MOVE 16 TO RETURN-CODE
               GOBACK
           END-IF
           ADD CUST-TOTAL TO GRAND-TOTAL
           MOVE CUST-TOTAL TO EDIT-TOTAL
           DISPLAY '  TOTAL         ' EDIT-TOTAL.
