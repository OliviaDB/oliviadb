      * One record type per segment of PARTDB, in the file as the source
      * system wrote it: variable-length records with a record descriptor
      * word, the first byte says which segment the record holds.
       01  PART-REC.
           05  SEG-ID                PIC X(1).
           05  PART-DATA.
               10  PARTNO            PIC X(8).
               10  DESC              PIC X(12).
               10  PRICE             PIC S9(7) COMP-3.
           05  NOTE-DATA REDEFINES PART-DATA.
               10  TEXT              PIC X(10).
