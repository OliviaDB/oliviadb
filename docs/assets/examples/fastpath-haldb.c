/* SPDX-License-Identifier: Apache-2.0 */
/* Fast Path and HALDB with the Enterprise DL/I library: a DEDB with subset pointers and
 * sequential dependents, an MSDB with FLD, and a PHDAM database with a PSINDEX.
 * Run with an empty directory for the store. */
#include <stdio.h>
#include <string.h>
#include "oliviadb_dli.h"

static const char *DEFINITIONS[] = {
    /* DEDB */
    "         DBD   NAME=FPDB,ACCESS=DEDB,RMNAME=OLVHASH1\n"
    "         AREA  DD1=FPAREA,SIZE=1024,ROOT=(10,5),UOW=(15,10)\n"
    "         SEGM  NAME=ACCT,PARENT=0,BYTES=4\n"
    "         FIELD NAME=(ANO,SEQ,U),BYTES=4,START=1,TYPE=C\n"
    "         SEGM  NAME=LOG,PARENT=ACCT,BYTES=4,TYPE=SEQ\n"
    "         SEGM  NAME=TRAN,PARENT=ACCT,BYTES=4,TYPE=DIR,SSPTR=1\n"
    "         FIELD NAME=TNO,BYTES=4,START=1,TYPE=C\n"
    "         DBDGEN\n",
    "         PCB   TYPE=DB,DBDNAME=FPDB,PROCOPT=A,KEYLEN=4\n"
    "         SENSEG NAME=ACCT,PARENT=0\n"
    "         SENSEG NAME=LOG,PARENT=ACCT,PROCOPT=GI\n"
    "         SENSEG NAME=TRAN,PARENT=ACCT,SSPTR=((1,U))\n"
    "         PSBGEN LANG=COBOL,PSBNAME=FPPSB\n",
    /* MSDB */
    "         DBD   NAME=LEDGER,ACCESS=MSDB\n"
    "         DATASET REL=NO\n"
    "         SEGM  NAME=BAL,BYTES=8\n"
    "         FIELD NAME=(BNO,SEQ,U),BYTES=4,START=1,TYPE=C\n"
    "         FIELD NAME=AMOUNT,BYTES=4,START=5,TYPE=P\n"
    "         DBDGEN\n",
    "         PCB   TYPE=DB,DBDNAME=LEDGER,PROCOPT=R,KEYLEN=4\n"
    "         SENSEG NAME=BAL,PARENT=0\n"
    "         PSBGEN LANG=COBOL,PSBNAME=MSPSB\n",
    /* HALDB: PHDAM with a partitioned secondary index */
    "         DBD   NAME=CUSTDB,ACCESS=(PHDAM,OSAM),RMNAME=(OLVHASH1,2,5)\n"
    "         SEGM  NAME=CUST,PARENT=0,BYTES=10\n"
    "         FIELD NAME=(CNO,SEQ,U),BYTES=6,START=1,TYPE=C\n"
    "         FIELD NAME=CITY,BYTES=4,START=7,TYPE=C\n"
    "         LCHILD NAME=(XCITY,CITYDB),PTR=INDX\n"
    "         XDFLD NAME=CITYX,SRCH=CITY,SUBSEQ=CNO\n"
    "         DBDGEN\n",
    "         DBD   NAME=CITYDB,ACCESS=PSINDEX\n"
    "         SEGM  NAME=XCITY,PARENT=0,BYTES=10\n"
    "         FIELD NAME=(CITY,SEQ,U),BYTES=10,START=1\n"
    "         LCHILD NAME=(CUST,CUSTDB),INDEX=CITYX,PTR=SNGL\n"
    "         DBDGEN\n",
    "         PCB   TYPE=DB,DBDNAME=CUSTDB,PROCOPT=LS,KEYLEN=10\n"
    "         SENSEG NAME=CUST,PARENT=0\n"
    "         PSBGEN LANG=COBOL,PSBNAME=LOADPSB\n",
    "         PCB   TYPE=DB,DBDNAME=CUSTDB,PROCSEQ=CITYDB,KEYLEN=10\n"
    "         SENSEG NAME=CUST,PARENT=0\n"
    "         PSBGEN LANG=COBOL,PSBNAME=CITYPSB\n",
};

static const char *PARTITIONS =
    "  INIT.DB DBD(CUSTDB) TYPHALDB\n"
    "  INIT.PART DBD(CUSTDB) PART(CUSTA) KEYSTRNG(C00002)\n"
    "  INIT.PART DBD(CUSTDB) PART(CUSTB) KEYSTRNG(X'FF')\n"
    "  INIT.DB DBD(CITYDB) TYPHALDB\n"
    "  INIT.PART DBD(CITYDB) PART(CITYA) KEYSTRNG(M)\n"
    "  INIT.PART DBD(CITYDB) PART(CITYB) KEYSTRNG(X'FF')\n";

/* One call on the database PCB. Prints the status (blank is shown as "ok") and, for a call
 * that reads, the first `show` bytes of the I/O area. */
static void call(oliviadb_program *p, const char *func, char *io, const char *ssa1, const char *ssa2, int show) {
    oliviadb_arg args[3] = {{io, 64}, {(void *)ssa1, ssa1 ? strlen(ssa1) : 0}, {(void *)ssa2, ssa2 ? strlen(ssa2) : 0}};
    int n = 1 + (ssa1 != NULL) + (ssa2 != NULL);
    oliviadb_call(p, 1, func, NULL, 0, args, n);
    const char *status = (const char *)oliviadb_pcb_address(p, 1) + 10;
    int ok = status[0] == ' ';
    printf("%.4s %-30s %.2s", func, ssa2 ? ssa2 : ssa1 ? ssa1 : "", ok ? "ok" : status);
    if (ok && show) printf("  %.*s", show, io);
    printf("\n");
}

static oliviadb_program *schedule(oliviadb_system *sys, const char *psb) {
    oliviadb_program *p = oliviadb_schedule(sys, psb, OLIVIADB_RUNTIME_ASCII_BE);
    if (!p) fprintf(stderr, "%s: %s\n", psb, oliviadb_last_error());
    return p;
}

static void dedb(oliviadb_system *sys) {
    puts("-- DEDB");
    oliviadb_program *p = schedule(sys, "FPPSB");
    oliviadb_set_bmp(p, 1); /* a DB batch program cannot use a DEDB or an MSDB */
    char io[64];
    const char *acct = "ACCT    (ANO     = A001)";
    memcpy(io, "A001", 4);
    call(p, "ISRT", io, "ACCT     ", NULL, 0);
    for (int i = 1; i <= 3; i++) {
        snprintf(io, sizeof io, "T%03d", i);
        call(p, "ISRT", io, acct, "TRAN     ", 0);
        snprintf(io, sizeof io, "L%03d", i);
        call(p, "ISRT", io, acct, "LOG      ", 0);
    }
    /* Sequential dependents are read newest first. */
    call(p, "GU  ", io, acct, NULL, 4);
    call(p, "GNP ", io, "LOG      ", NULL, 4);
    /* S1 sets subset pointer 1 at the segment read, R1 starts there, Z1 unsets it. */
    call(p, "GU  ", io, acct, "TRAN    *S1(TNO     = T002)", 4);
    call(p, "GU  ", io, acct, "TRAN    *R1", 4);
    call(p, "GU  ", io, acct, "TRAN    *Z1", 4);
    call(p, "GU  ", io, acct, "TRAN    *R1", 4);
    oliviadb_sync(p); /* a Fast Path program ends right after a sync point */
    oliviadb_terminate(p);
}

/* One MSDBINIT record: length, X'0000', DBD name, segment count, type X'11' (not
 * terminal-related), key length, key, segment. */
static size_t msdbinit_record(unsigned char *out, const unsigned char *segment) {
    unsigned char r[30] = {0, 30, 0, 0, 'L', 'E', 'D', 'G', 'E', 'R', ' ', ' ', 0, 0, 0, 1, 0x11, 4};
    memcpy(r + 18, segment, 4);
    memcpy(r + 22, segment, 8);
    memcpy(out, r, sizeof r);
    return sizeof r;
}

/* A field search argument: field name (8), status byte, operator, value, then '*' when
 * another one follows, else a blank. */
static size_t fsa(char *out, const char *field, char op, const char *value, size_t len, char next) {
    memset(out, ' ', 9);
    memcpy(out, field, strlen(field));
    out[9] = op;
    memcpy(out + 10, value, len);
    out[10 + len] = next;
    return 11 + len;
}

static void msdb(oliviadb_system *sys) {
    puts("-- MSDB");
    unsigned char record[30];
    const unsigned char segment[8] = {'B', '0', '0', '1', 0x00, 0x00, 0x10, 0x0C}; /* +100 */
    size_t n = msdbinit_record(record, segment);
    printf("loaded %lld\n", (long long)oliviadb_load_msdbinit(sys, record, n, OLIVIADB_RUNTIME_ASCII_BE));
    oliviadb_program *p = schedule(sys, "MSPSB");
    oliviadb_set_bmp(p, 1);
    char io[64];
    const char *q = "BAL     (BNO     = B001)";
    /* FLD: add 5 when the amount is at least 50. */
    memset(io, ' ', sizeof io);
    size_t at = fsa(io, "AMOUNT", 'H', "\x05\x0C", 2, '*');
    fsa(io + at, "AMOUNT", '+', "\x5C", 1, ' ');
    call(p, "FLD ", io, q, NULL, 0);
    /* The same verification against 900 fails: FE, and the status byte of that FSA is D. */
    memset(io, ' ', sizeof io);
    at = fsa(io, "AMOUNT", 'H', "\x90\x0C", 2, '*');
    fsa(io + at, "AMOUNT", '+', "\x5C", 1, ' ');
    call(p, "FLD ", io, q, NULL, 0);
    printf("FSA status byte: %c\n", io[8]);
    /* The change shows after the sync point. */
    call(p, "GU  ", io, q, NULL, 0);
    printf("before sync: %02X%02X%02X%02X\n", io[4] & 0xff, io[5] & 0xff, io[6] & 0xff, io[7] & 0xff);
    oliviadb_sync(p);
    call(p, "GU  ", io, q, NULL, 0);
    printf("after sync:  %02X%02X%02X%02X\n", io[4] & 0xff, io[5] & 0xff, io[6] & 0xff, io[7] & 0xff);
    oliviadb_sync(p);
    oliviadb_terminate(p);
}

static void haldb(oliviadb_system *sys) {
    puts("-- PHDAM and PSINDEX");
    if (oliviadb_define_partitions(sys, PARTITIONS, OLIVIADB_RUNTIME_ASCII_BE))
        fprintf(stderr, "%s\n", oliviadb_last_error());
    const char *rows[] = {"C00001ROME", "C00002OSLO", "C00003BERN", "C00004OSLO"};
    char io[64];
    oliviadb_program *load = schedule(sys, "LOADPSB");
    /* A HALDB load is in key order within each partition. */
    for (int i = 0; i < 4; i++) {
        memcpy(io, rows[i], 10);
        call(load, "ISRT", io, "CUST     ", NULL, 0);
    }
    oliviadb_terminate(load);
    /* Through the index: by city, across the partitions. */
    oliviadb_program *p = schedule(sys, "CITYPSB");
    call(p, "GU  ", io, "CUST    (CITYX   = OSLO)", NULL, 10);
    call(p, "GN  ", io, "CUST    (CITYX   = OSLO)", NULL, 10);
    call(p, "GN  ", io, "CUST    (CITYX   = OSLO)", NULL, 10);
    call(p, "GU  ", io, "CUST    (CITYX   = KIEV)", NULL, 10);
    oliviadb_terminate(p);
}

int main(int argc, char **argv) {
    oliviadb_system *sys = oliviadb_open(argv[argc - 1], 1);
    if (!sys) return 1;
    for (size_t i = 0; i < sizeof DEFINITIONS / sizeof *DEFINITIONS; i++)
        if (oliviadb_define(sys, DEFINITIONS[i], strlen(DEFINITIONS[i]))) {
            fprintf(stderr, "definition %zu: %s\n", i, oliviadb_last_error());
            return 1;
        }
    dedb(sys);
    msdb(sys);
    haldb(sys);
    oliviadb_close(sys);
    return 0;
}
