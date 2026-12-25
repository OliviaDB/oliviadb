/* SPDX-License-Identifier: Apache-2.0 */
/* The calls a program built by GCC COBOL (gcobol) makes. Its CALL-CONVENTION COBOL, the default,
 * renders CALL 'CBLTDLI' as the symbol cbltdli (the gcobol manual, ">>CALL-CONVENTION"), and before
 * every CALL it stores the number of arguments in `int __gg__call_parameter_count` of libgcobol
 * (GCC, gcc/cobol/genapi.cc: "Let the called program know how many parameters we are passing";
 * libgcobol/libgcobol.cc defines it). It passes no parmcount and no NULL after the last argument.
 * This program stands in for such a caller: it defines that variable and sets it as gcobol does.
 * Expected statuses are IMS's (Messages and Codes, Volume 4, "DL/I status codes"). Prints "ok". */
#include "oliviadb_dli.h"
#include <stdio.h>
#include <string.h>

int __gg__call_parameter_count = 0x7fffffff;

int cbltdli(void *, ...);
int ceetdli(void *, ...);
int asmtdli(void *, ...);

static const char *DBD =
    "         DBD   NAME=BANKDB,ACCESS=(HIDAM,VSAM)\n"
    "         SEGM  NAME=CUST,PARENT=0,BYTES=20\n         FIELD NAME=(CUSTNO,SEQ,U),BYTES=6,START=1\n"
    "         DBDGEN\n         FINISH\n         END\n";
static const char *PSB =
    "         PCB   TYPE=DB,DBDNAME=BANKDB,PROCOPT=A,KEYLEN=6\n         SENSEG NAME=CUST,PARENT=0\n"
    "         PSBGEN LANG=COBOL,PSBNAME=BANKPSB,CMPAT=YES\n         END\n";

static int fails = 0;
#define CHECK(c, msg) do { if (!(c)) { printf("FAIL: %s (%s)\n", msg, oliviadb_last_error()); fails++; } } while (0)
/* A CALL: the count, then exactly that many arguments. */
#define CALL(n, f, ...) (__gg__call_parameter_count = (n), f(__VA_ARGS__))

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    oliviadb_system *s = oliviadb_open(argv[1], 1);
    CHECK(s && oliviadb_define(s, DBD, strlen(DBD)) == 0 && oliviadb_define(s, PSB, strlen(PSB)) == 0, "define");
    oliviadb_program *p = oliviadb_schedule(s, "BANKPSB", OLIVIADB_RUNTIME_ASCII_BE);
    CHECK(p != NULL, "schedule");
    oliviadb_set_current(p);
    unsigned char *pcb = oliviadb_pcb_address(p, 1);
    char isrt[] = "ISRT", gu[] = "GU  ", unq[] = "CUST     ";
    char io[21] = "C00001ALPHA         ", hit[] = "CUST    (CUSTNO  = C00001)", miss[] = "CUST    (CUSTNO  = C99999)";
    CALL(4, cbltdli, isrt, pcb, io, unq);
    CHECK(memcmp(pcb + 10, "  ", 2) == 0, "ISRT: blank status");
    CALL(4, ceetdli, isrt, pcb, io, unq);
    CHECK(memcmp(pcb + 10, "II", 2) == 0, "ISRT again: II");
    memset(io, 0, 20);
    CALL(4, asmtdli, gu, pcb, io, hit);
    CHECK(memcmp(pcb + 10, "  ", 2) == 0 && memcmp(io, "C00001ALPHA", 11) == 0, "GU");
    /* A COBOL caller gets 0 for a status code (IMS's COBOL interface routine returns none). */
    CHECK(CALL(4, cbltdli, gu, pcb, io, miss) == 0, "GU of a missing key returns 0 to a COBOL caller");
    CHECK(memcmp(pcb + 10, "GE", 2) == 0, "GE");
    /* Wrong counts: a status or a refusal, never a read past the arguments passed (the pointers
     * beyond them are whatever the registers hold; here they are invalid on purpose). */
    void *bad = (void *)8;
    const char *funcs[] = {"GU  ", "GHU ", "GN  ", "GNP ", "ISRT", "REPL", "DLET"};
    for (int i = 0; i < 7; i++) {
        memset(pcb + 10, '?', 2);
        int rc = CALL(2, cbltdli, (void *)funcs[i], pcb, bad, bad);
        printf("%s without I/O area: rc=%d status=[%.2s]\n", funcs[i], rc, pcb + 10);
        fflush(stdout);
        CHECK(memcmp(pcb + 10, "??", 2) != 0 || rc < 0, "a status in the PCB, or a refusal");
    }
    puts("function code only"); fflush(stdout);
    int only = CALL(1, cbltdli, gu, bad, bad, bad);
    printf("rc=%d %s\n", only, oliviadb_last_error()); fflush(stdout);
    CHECK(CALL(0, cbltdli, bad, bad, bad, bad) == -1, "no arguments");
    CHECK(strstr(oliviadb_last_error(), "argument") != NULL, "the refusal names the argument count");
    CHECK(CALL(0x7fffffff, cbltdli, gu, pcb, io, hit, NULL) == -1, "no count at all: a NULL-ended list is not guessed");
    CHECK(oliviadb_terminate(p) == 0, "terminate");
    oliviadb_close(s);
    if (fails == 0) printf("ok\n");
    return fails == 0 ? 0 : 1;
}
