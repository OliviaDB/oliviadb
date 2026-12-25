/* SPDX-License-Identifier: Apache-2.0 */
/* A program that copies a GSAM data set, takes symbolic checkpoints and restarts with XRST,
 * which repositions both data sets (Application Programming, IMS 15.2, "Symbolic CHKP and
 * XRST with GSAM"). Phase 1 loads ten records, copies five, checkpoints, copies two and ends
 * without committing them; phase 2 restarts, copies two, checkpoints, copies one and ends the
 * same way; phase 3 restarts and copies the rest. The output holds every record once. Runs in
 * process, and unchanged in client mode. Prints "ok" and exits 0.
 * usage: gsam_restart STORE PHASE */
#include "oliviadb_dli.h"
#include <stdio.h>
#include <string.h>
#include <unistd.h>

static const char *DBD_COPY =
    "         DBD   NAME=GSCOPY,ACCESS=(GSAM,BSAM)\n"
    "         DATASET DD1=GIN,DD2=GOUT,RECFM=F,RECORD=20\n"
    "         DBDGEN\n         FINISH\n         END\n";
static const char *DBD_ENDS =
    "         DBD   NAME=GSENDS,ACCESS=(GSAM,BSAM)\n"
    "         DATASET DD1=GOUT,DD2=GIN,RECFM=F,RECORD=20\n"
    "         DBDGEN\n         FINISH\n         END\n";
static const char *PSB_COPY =
    "         PCB   TYPE=GSAM,DBDNAME=GSCOPY,PROCOPT=GS\n"
    "         PCB   TYPE=GSAM,DBDNAME=GSCOPY,PROCOPT=LS\n"
    "         PSBGEN LANG=COBOL,PSBNAME=COPY,CMPAT=YES\n         END\n";
static const char *PSB_LOAD =
    "         PCB   TYPE=GSAM,DBDNAME=GSENDS,PROCOPT=LS\n"
    "         PSBGEN LANG=COBOL,PSBNAME=LOAD,CMPAT=YES\n         END\n";
static const char *PSB_READ =
    "         PCB   TYPE=GSAM,DBDNAME=GSENDS,PROCOPT=GS\n"
    "         PSBGEN LANG=COBOL,PSBNAME=BACK,CMPAT=YES\n         END\n";

#define CHECK(c, msg) do { if (!(c)) { printf("FAIL: %s (%s)\n", msg, oliviadb_last_error()); return 1; } } while (0)
#define STATUS(a, b) (((a) << 8) | (b))

static int call(oliviadb_program *p, int pcb, const char *func, void *io, size_t len) {
    oliviadb_arg a = {io, len};
    return oliviadb_call(p, pcb, func, NULL, 0, &a, 1);
}

/* CHKP and XRST: I/O area length, I/O area, area length, the save area. */
static int symbolic(oliviadb_program *p, const char *func, const char *id, unsigned char *counter) {
    unsigned char len[4] = {0, 0, 0, 14}, area_len[4] = {0, 0, 0, 1}, io[15];
    snprintf((char *)io, sizeof io, "%-14s", id);
    oliviadb_arg a[4] = {{len, 4}, {io, 14}, {area_len, 4}, {counter, 1}};
    return oliviadb_call(p, 0, func, NULL, 0, a, 4);
}

/* Copy records first..last, checking that the input gives them in turn. */
static int copy(oliviadb_program *p, int first, int last) {
    for (int i = first; i <= last; i++) {
        char rec[21], want[21];
        snprintf(want, sizeof want, "REC%02d%15s", i, "");
        CHECK(call(p, 1, "GN  ", rec, 20) == 0, "GN");
        CHECK(memcmp(rec, want, 20) == 0, "the input's next record");
        CHECK(call(p, 2, "ISRT", rec, 20) == 0, "ISRT");
    }
    return 0;
}

int main(int argc, char **argv) {
    if (argc < 3) return 2;
    int phase = argv[2][0] - '0';
    oliviadb_system *s = oliviadb_open(argv[1], 1);
    CHECK(s, "open");
    const char *defs[] = {DBD_COPY, DBD_ENDS, PSB_COPY, PSB_LOAD, PSB_READ};
    for (int i = 0; i < 5; i++)
        CHECK(oliviadb_define(s, defs[i], strlen(defs[i])) == 0, "define");
    unsigned char counter = 0;
    if (phase == 1) {
        oliviadb_program *load = oliviadb_schedule(s, "LOAD", OLIVIADB_RUNTIME_ASCII_BE);
        CHECK(load, "schedule LOAD");
        for (int i = 1; i <= 10; i++) {
            char rec[21];
            snprintf(rec, sizeof rec, "REC%02d%15s", i, "");
            CHECK(call(load, 1, "ISRT", rec, 20) == 0, "load");
        }
        CHECK(oliviadb_terminate(load) == 0, "terminate LOAD");
    }
    oliviadb_program *p = oliviadb_schedule(s, "COPY", OLIVIADB_RUNTIME_ASCII_BE);
    CHECK(p, "schedule COPY");
    if (phase == 1) {
        if (copy(p, 1, 5)) return 1;
        counter = 5;
        CHECK(symbolic(p, "CHKP", "GSCHKP01", &counter) == 0, "CHKP 1");
        if (copy(p, 6, 7)) return 1;
    } else if (phase == 2) {
        CHECK(symbolic(p, "XRST", "GSCHKP01", &counter) == 0 && counter == 5, "XRST 1");
        if (copy(p, 6, 7)) return 1;
        counter = 7;
        CHECK(symbolic(p, "CHKP", "GSCHKP02", &counter) == 0, "CHKP 2");
        if (copy(p, 8, 8)) return 1;
    } else {
        CHECK(symbolic(p, "XRST", "GSCHKP02", &counter) == 0 && counter == 7, "XRST 2");
        if (copy(p, 8, 10)) return 1;
        CHECK(oliviadb_terminate(p) == 0, "terminate COPY");
        oliviadb_program *back = oliviadb_schedule(s, "BACK", OLIVIADB_RUNTIME_ASCII_BE);
        CHECK(back, "schedule BACK");
        char rec[21], want[21];
        for (int i = 1; i <= 10; i++) {
            snprintf(want, sizeof want, "REC%02d%15s", i, "");
            CHECK(call(back, 1, "GN  ", rec, 20) == 0 && memcmp(rec, want, 20) == 0, "every record once");
        }
        CHECK(call(back, 1, "GN  ", rec, 20) == STATUS('G', 'B'), "nothing after the tenth");
        CHECK(oliviadb_terminate(back) == 0, "terminate BACK");
    }
    puts("ok");
    fflush(stdout);
    _exit(0); /* phases 1 and 2: the program ends without committing */
}
