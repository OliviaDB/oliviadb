      * Authorization summary: written for the tests of oliviadb codegen.
           05  SUM-ACCT-ID                  PIC S9(11) COMP-3.
           05  SUM-CUST-ID                  PIC  9(09).
           05  SUM-STATUS                   PIC  X(01).
               88 SUM-OPEN                  VALUE 'O'.
               88 SUM-CLOSED                VALUE 'C'.
           05  SUM-FLAG                     PIC  X(02) OCCURS 3 TIMES.
           05  SUM-LIMIT                    PIC S9(07)V99 COMP-3.
           05  SUM-COUNT                    PIC S9(04) COMP.
           05  SUM-TOTAL                    PIC S9(09) COMP.
           05  FILLER                       PIC X(22).
           05  FILLER          PIC X(5).
