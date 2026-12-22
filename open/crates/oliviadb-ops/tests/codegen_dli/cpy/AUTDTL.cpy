      * Authorization detail: the key is a group of two packed items.
           05  DTL-KEY.
               10 DTL-DATE                  PIC S9(05) COMP-3.
               10 DTL-TIME                  PIC S9(09) COMP-3.
           05  DTL-KIND                     PIC  X(01).
           05  DTL-AMOUNT                   PIC S9(07)V99 COMP-3.
           05  DTL-CARD-TEXT                PIC  X(16).
           05  DTL-CARD-PARTS REDEFINES DTL-CARD-TEXT.
               10 DTL-CARD-BIN              PIC  X(06).
               10 DTL-CARD-REST             PIC  X(10).
           05  DTL-MERCHANT                 PIC  X(30).
           05  FILLER                       PIC X(15).
           05  FILLER          PIC X(5).
