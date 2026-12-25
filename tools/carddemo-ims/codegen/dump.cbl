      * SPDX-License-Identifier: Apache-2.0
      * What CardDemo's unload program PAUDBUNL wrote (OUTFIL1: the
      * summaries; OUTFIL2: each detail after its account's key), one
      * line per segment with every field, through CardDemo's own
      * copybooks. The reference the generated code is compared with.
       IDENTIFICATION DIVISION.
       PROGRAM-ID. DUMPUNL.
       ENVIRONMENT DIVISION.
       INPUT-OUTPUT SECTION.
       FILE-CONTROL.
           SELECT ROOTS ASSIGN TO "OUTFIL1"
               ORGANIZATION SEQUENTIAL.
           SELECT KIDS ASSIGN TO "OUTFIL2"
               ORGANIZATION SEQUENTIAL.
       DATA DIVISION.
       FILE SECTION.
       FD  ROOTS.
       01  ROOT-REC                 PIC X(100).
       FD  KIDS.
       01  KID-REC.
           05  KID-ACCT             PIC S9(11) COMP-3.
           05  KID-DATA             PIC X(200).
       WORKING-STORAGE SECTION.
       01  SUMMARY-SEG.
       COPY CIPAUSMY.
       01  DETAIL-SEG.
       COPY CIPAUDTY.
       01  NUM                      PIC -(17)9.
       01  DEC                      PIC -(14)9.99.
       01  DONE                     PIC X VALUE "N".
       PROCEDURE DIVISION.
       MAIN.
           OPEN INPUT ROOTS KIDS
           PERFORM UNTIL DONE = "Y"
               READ ROOTS INTO SUMMARY-SEG
                   AT END MOVE "Y" TO DONE
                   NOT AT END PERFORM SUMMARY-LINE
               END-READ
           END-PERFORM
           MOVE "N" TO DONE
           PERFORM UNTIL DONE = "Y"
               READ KIDS
                   AT END MOVE "Y" TO DONE
                   NOT AT END PERFORM DETAIL-LINE
               END-READ
           END-PERFORM
           CLOSE ROOTS KIDS
           STOP RUN.
       SUMMARY-LINE.
               MOVE PA-ACCT-ID TO NUM
               DISPLAY "PAUTSUM0|" FUNCTION TRIM(NUM)
                   WITH NO ADVANCING
               MOVE PA-ACCT-ID TO NUM
               DISPLAY "|PA-ACCT-ID="
                   FUNCTION TRIM(NUM)
                   WITH NO ADVANCING
               MOVE PA-CUST-ID TO NUM
               DISPLAY "|PA-CUST-ID="
                   FUNCTION TRIM(NUM)
                   WITH NO ADVANCING
               DISPLAY "|PA-AUTH-STATUS="
                   PA-AUTH-STATUS
                   WITH NO ADVANCING
               DISPLAY "|PA-ACCOUNT-STATUS(1)="
                   PA-ACCOUNT-STATUS(1)
                   WITH NO ADVANCING
               DISPLAY "|PA-ACCOUNT-STATUS(2)="
                   PA-ACCOUNT-STATUS(2)
                   WITH NO ADVANCING
               DISPLAY "|PA-ACCOUNT-STATUS(3)="
                   PA-ACCOUNT-STATUS(3)
                   WITH NO ADVANCING
               DISPLAY "|PA-ACCOUNT-STATUS(4)="
                   PA-ACCOUNT-STATUS(4)
                   WITH NO ADVANCING
               DISPLAY "|PA-ACCOUNT-STATUS(5)="
                   PA-ACCOUNT-STATUS(5)
                   WITH NO ADVANCING
               MOVE PA-CREDIT-LIMIT TO DEC
               DISPLAY "|PA-CREDIT-LIMIT="
                   FUNCTION TRIM(DEC)
                   WITH NO ADVANCING
               MOVE PA-CASH-LIMIT TO DEC
               DISPLAY "|PA-CASH-LIMIT="
                   FUNCTION TRIM(DEC)
                   WITH NO ADVANCING
               MOVE PA-CREDIT-BALANCE TO DEC
               DISPLAY "|PA-CREDIT-BALANCE="
                   FUNCTION TRIM(DEC)
                   WITH NO ADVANCING
               MOVE PA-CASH-BALANCE TO DEC
               DISPLAY "|PA-CASH-BALANCE="
                   FUNCTION TRIM(DEC)
                   WITH NO ADVANCING
               MOVE PA-APPROVED-AUTH-CNT TO NUM
               DISPLAY "|PA-APPROVED-AUTH-CNT="
                   FUNCTION TRIM(NUM)
                   WITH NO ADVANCING
               MOVE PA-DECLINED-AUTH-CNT TO NUM
               DISPLAY "|PA-DECLINED-AUTH-CNT="
                   FUNCTION TRIM(NUM)
                   WITH NO ADVANCING
               MOVE PA-APPROVED-AUTH-AMT TO DEC
               DISPLAY "|PA-APPROVED-AUTH-AMT="
                   FUNCTION TRIM(DEC)
                   WITH NO ADVANCING
               MOVE PA-DECLINED-AUTH-AMT TO DEC
               DISPLAY "|PA-DECLINED-AUTH-AMT="
                   FUNCTION TRIM(DEC)
                   WITH NO ADVANCING
               DISPLAY SPACE.
       DETAIL-LINE.
               MOVE KID-DATA TO DETAIL-SEG
               MOVE KID-ACCT TO NUM
               DISPLAY "PAUTDTL1|" FUNCTION TRIM(NUM)
                   WITH NO ADVANCING
               DISPLAY "|PAUT9CTS="
                   FUNCTION HEX-OF(PA-AUTHORIZATION-KEY)
                   WITH NO ADVANCING
               MOVE PA-AUTH-DATE-9C TO NUM
               DISPLAY "|PA-AUTH-DATE-9C="
                   FUNCTION TRIM(NUM)
                   WITH NO ADVANCING
               MOVE PA-AUTH-TIME-9C TO NUM
               DISPLAY "|PA-AUTH-TIME-9C="
                   FUNCTION TRIM(NUM)
                   WITH NO ADVANCING
               DISPLAY "|PA-AUTH-ORIG-DATE="
                   PA-AUTH-ORIG-DATE
                   WITH NO ADVANCING
               DISPLAY "|PA-AUTH-ORIG-TIME="
                   PA-AUTH-ORIG-TIME
                   WITH NO ADVANCING
               DISPLAY "|PA-CARD-NUM="
                   PA-CARD-NUM
                   WITH NO ADVANCING
               DISPLAY "|PA-AUTH-TYPE="
                   PA-AUTH-TYPE
                   WITH NO ADVANCING
               DISPLAY "|PA-CARD-EXPIRY-DATE="
                   PA-CARD-EXPIRY-DATE
                   WITH NO ADVANCING
               DISPLAY "|PA-MESSAGE-TYPE="
                   PA-MESSAGE-TYPE
                   WITH NO ADVANCING
               DISPLAY "|PA-MESSAGE-SOURCE="
                   PA-MESSAGE-SOURCE
                   WITH NO ADVANCING
               DISPLAY "|PA-AUTH-ID-CODE="
                   PA-AUTH-ID-CODE
                   WITH NO ADVANCING
               DISPLAY "|PA-AUTH-RESP-CODE="
                   PA-AUTH-RESP-CODE
                   WITH NO ADVANCING
               DISPLAY "|PA-AUTH-RESP-REASON="
                   PA-AUTH-RESP-REASON
                   WITH NO ADVANCING
               MOVE PA-PROCESSING-CODE TO NUM
               DISPLAY "|PA-PROCESSING-CODE="
                   FUNCTION TRIM(NUM)
                   WITH NO ADVANCING
               MOVE PA-TRANSACTION-AMT TO DEC
               DISPLAY "|PA-TRANSACTION-AMT="
                   FUNCTION TRIM(DEC)
                   WITH NO ADVANCING
               MOVE PA-APPROVED-AMT TO DEC
               DISPLAY "|PA-APPROVED-AMT="
                   FUNCTION TRIM(DEC)
                   WITH NO ADVANCING
               DISPLAY "|PA-MERCHANT-CATAGORY-CODE="
                   PA-MERCHANT-CATAGORY-CODE
                   WITH NO ADVANCING
               DISPLAY "|PA-ACQR-COUNTRY-CODE="
                   PA-ACQR-COUNTRY-CODE
                   WITH NO ADVANCING
               MOVE PA-POS-ENTRY-MODE TO NUM
               DISPLAY "|PA-POS-ENTRY-MODE="
                   FUNCTION TRIM(NUM)
                   WITH NO ADVANCING
               DISPLAY "|PA-MERCHANT-ID="
                   PA-MERCHANT-ID
                   WITH NO ADVANCING
               DISPLAY "|PA-MERCHANT-NAME="
                   PA-MERCHANT-NAME
                   WITH NO ADVANCING
               DISPLAY "|PA-MERCHANT-CITY="
                   PA-MERCHANT-CITY
                   WITH NO ADVANCING
               DISPLAY "|PA-MERCHANT-STATE="
                   PA-MERCHANT-STATE
                   WITH NO ADVANCING
               DISPLAY "|PA-MERCHANT-ZIP="
                   PA-MERCHANT-ZIP
                   WITH NO ADVANCING
               DISPLAY "|PA-TRANSACTION-ID="
                   PA-TRANSACTION-ID
                   WITH NO ADVANCING
               DISPLAY "|PA-MATCH-STATUS="
                   PA-MATCH-STATUS
                   WITH NO ADVANCING
               DISPLAY "|PA-AUTH-FRAUD="
                   PA-AUTH-FRAUD
                   WITH NO ADVANCING
               DISPLAY "|PA-FRAUD-RPT-DATE="
                   PA-FRAUD-RPT-DATE
                   WITH NO ADVANCING
               DISPLAY SPACE.
