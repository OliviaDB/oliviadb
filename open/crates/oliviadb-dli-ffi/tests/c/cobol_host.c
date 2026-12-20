/* SPDX-License-Identifier: Apache-2.0 */
/* Host of the GnuCOBOL tests (c_abi.rs, cobol_argument_count): defines a one-segment database,
 * schedules its PSB for ASCII data and calls the COBOL program DLIPGM with the PCB.
 * usage: cobol_host <store directory> */
#include <stddef.h>
#include <libcob.h>
#include <stdio.h>
#include <string.h>
#include "oliviadb_dli.h"

extern int DLIPGM(void *pcb);

static const char DBD[] =
    "         DBD   NAME=CNTDB,ACCESS=(HIDAM,VSAM)\n"
    "         SEGM  NAME=REC,PARENT=0,BYTES=20\n"
    "         FIELD NAME=(RKEY,SEQ,U),BYTES=4,START=1,TYPE=C\n";
static const char PSB[] =
    "         PCB   TYPE=DB,DBDNAME=CNTDB,PROCOPT=A,KEYLEN=4\n"
    "         SENSEG NAME=REC,PARENT=0\n"
    "         PSBGEN LANG=COBOL,PSBNAME=CNTPSB\n";

static oliviadb_program *current_prog;

/* CALL 'OLVBKO' from the COBOL program: back the unit of work out (no arguments, as a test harness
 * that isolates its tests by backout calls it). */
int OLVBKO(void) {
    return oliviadb_backout(current_prog);
}

static const char *store_dir;
static oliviadb_system *current_sys;
static int store_no;

/* CALL 'OLVRESCHED' USING pointer: end the program (backing out what it did), close the store,
 * open a new one, schedule again and give the new I/O PCB's neighbour, the database PCB. */
int OLVRESCHED(void **pcb) {
    char dir[1024];
    oliviadb_backout(current_prog);
    oliviadb_terminate(current_prog);
    oliviadb_close(current_sys);
    snprintf(dir, sizeof dir, "%s-%d", store_dir, ++store_no);
    current_sys = oliviadb_open(dir, 1);
    if (!current_sys || oliviadb_define(current_sys, DBD, strlen(DBD)) != 0 || oliviadb_define(current_sys, PSB, strlen(PSB)) != 0) return 16;
    current_prog = oliviadb_schedule(current_sys, "CNTPSB", OLIVIADB_RUNTIME_ASCII_BE);
    if (!current_prog) return 16;
    oliviadb_set_current(current_prog);
    *pcb = oliviadb_pcb_address(current_prog, 1);
    return 0;
}

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    cob_init(0, NULL);
    store_dir = argv[1];
    oliviadb_system *sys = oliviadb_open(argv[1], 1);
    current_sys = sys;
    if (!sys || oliviadb_define(sys, DBD, strlen(DBD)) != 0 || oliviadb_define(sys, PSB, strlen(PSB)) != 0) {
        fprintf(stderr, "%s\n", oliviadb_last_error());
        return 1;
    }
    oliviadb_program *prog = oliviadb_schedule(sys, "CNTPSB", OLIVIADB_RUNTIME_ASCII_BE);
    if (!prog) {
        fprintf(stderr, "%s\n", oliviadb_last_error());
        return 1;
    }
    current_prog = prog;
    oliviadb_set_current(prog);
    DLIPGM(oliviadb_pcb_address(prog, 1));
    int rc = oliviadb_terminate(current_prog);
    oliviadb_close(current_sys);
    return rc == 0 ? 0 : 1;
}
