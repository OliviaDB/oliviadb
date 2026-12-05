/* SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial */
/* An HDAM database in client mode: the DBD names a randomizing module (DFSHDC40) that only the
 * server registers. The client's copy of the library gives the PCB shapes and places no
 * roots, so scheduling does not need the module there. ISRT three roots, GU one, GN to the
 * end. Prints "ok" and exits 0 when every check holds. */
#include "oliviadb_dli.h"
#include <stdio.h>
#include <string.h>

static const char *DBD =
    "         DBD   NAME=HDB,ACCESS=(HDAM,VSAM),RMNAME=(DFSHDC40,2,5)\n"
    "         SEGM  NAME=ROOT,PARENT=0,BYTES=12\n"
    "         FIELD NAME=(RK,SEQ,U),BYTES=4,START=1,TYPE=C\n"
    "         DBDGEN\n         FINISH\n         END\n";
static const char *PSB =
    "         PCB   TYPE=DB,DBDNAME=HDB,PROCOPT=A,KEYLEN=4\n"
    "         SENSEG NAME=ROOT,PARENT=0\n"
    "         PSBGEN LANG=COBOL,PSBNAME=HPSB\n         END\n";

static int fails = 0;
#define CHECK(c, msg) do { if (!(c)) { printf("FAIL: %s (%s)\n", msg, oliviadb_last_error()); fails++; } } while (0)

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    oliviadb_system *s = oliviadb_open(argv[1], 1);
    CHECK(s != NULL, "open");
    if (!s) return 1;
    CHECK(oliviadb_define(s, DBD, strlen(DBD)) == 0, "define DBD");
    CHECK(oliviadb_define(s, PSB, strlen(PSB)) == 0, "define PSB");
    oliviadb_program *p = oliviadb_schedule(s, "HPSB", OLIVIADB_RUNTIME_ASCII_BE);
    CHECK(p != NULL, "schedule");
    if (!p) return 1;
    oliviadb_set_current(p);
    unsigned char *pcb = oliviadb_pcb_address(p, 1);
    char io[13] = {0};
    const char *roots[] = {"K001ALPHA   ", "K002BETA    ", "K003GAMMA   "};
    for (int i = 0; i < 3; i++) {
        memcpy(io, roots[i], 12);
        oliviadb_set_argc(4);
        CBLTDLI("ISRT", pcb, io, "ROOT     ");
        CHECK(memcmp(pcb + 10, "  ", 2) == 0, "ISRT");
    }
    oliviadb_set_argc(4);
    CBLTDLI("GU  ", pcb, io, "ROOT    (RK      = K002)");
    CHECK(memcmp(pcb + 10, "  ", 2) == 0 && memcmp(io, roots[1], 12) == 0, "GU");
    int n = 0;
    oliviadb_set_argc(4);
    CBLTDLI("GU  ", pcb, io, "ROOT     ");
    while (memcmp(pcb + 10, "  ", 2) == 0) {
        n++;
        oliviadb_set_argc(3);
        CBLTDLI("GN  ", pcb, io);
    }
    CHECK(memcmp(pcb + 10, "GB", 2) == 0 && n == 3, "GN to the end");
    CHECK(oliviadb_terminate(p) == 0, "terminate");
    oliviadb_close(s);
    if (fails == 0) printf("ok\n");
    return fails == 0 ? 0 : 1;
}
